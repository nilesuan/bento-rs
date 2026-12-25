use std::{
    collections::HashMap,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use async_trait::async_trait;
use jobs_domain::{Backlog, ClaimedJob, JobQueue, Lease, QueuedJob};
use kernel::{AppError, Clock, TimeDelta, Timestamp};
use lapin::{
    Acker, BasicProperties, Channel, Confirmation, Connection, ConnectionProperties,
    message::Delivery,
    options::{
        BasicAckOptions, BasicGetOptions, BasicNackOptions, BasicPublishOptions,
        BasicRejectOptions, ConfirmSelectOptions, QueueDeclareOptions,
    },
    types::{AMQPValue, FieldTable},
    uri::AMQPUri,
};
use tokio::task::AbortHandle;
use uuid::Uuid;

use crate::{CLAIM_BUDGET, message::Body};

/// The header that keeps a message in a quorum queue until its time, in
/// milliseconds since the Unix epoch. RabbitMQ keeps it from 4.4 on.
const DELIVERY_TIME: &str = "x-opt-delivery-time";
/// The header in which a quorum queue counts how often it has had a message
/// back, whatever brought it back: a reject, a nack, a consumer timeout, or
/// the close of the channel that held it. Its `x-delivery-count` counts only
/// failures, and from RabbitMQ 4.3 on, neither a nack nor a consumer timeout,
/// so a try that a consumer timeout ended would not count.
const ACQUIRED_COUNT: &str = "x-acquired-count";
/// How much sooner than its time, by this server's clock, a job may come
/// before it is more than the two clocks drifting apart.
const DRIFT: TimeDelta = TimeDelta::seconds(1);
/// How long connecting to the broker may take.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The heartbeat of a connection, in seconds, unless the URL sets one. lapin
/// gives up on a broker that has said nothing for twice as long, and looks
/// every half of it, so within 25 seconds. Until then, whatever waits for a
/// broker that hangs, or that the network cut off, waits on: with the 60 that
/// RabbitMQ suggests, for over two minutes, in which a worker counts as stuck,
/// and a server that stops outlasts the time it has. RabbitMQ calls 5 to 20
/// optimal: with less, a peer that is there may be given up on.
const HEARTBEAT_SECS: u16 = 10;

/// A job queue on RabbitMQ 4.4 or later: a durable quorum queue, which this
/// declares when it connects, unless it exists.
///
/// Each job is a message, whose body holds the job as JSON.
///
/// - **A job that waits** is sent with its time in the
///   `x-opt-delivery-time` header, and the queue keeps it until then.
/// - **A claim** asks for messages one at a time (`basic.get`), for 45
///   seconds at most, and holds them, unacknowledged, for its lease.
///   RabbitMQ has no lease of its own: when one runs out, this rejects the
///   message. RabbitMQ counts in the message's `x-acquired-count` each time
///   it has it back, whether from a reject, the closed connection of a
///   worker that stopped, or its consumer timeout. A job's tries are those
///   made before its message was sent, which the message holds, and those
///   RabbitMQ counted.
/// - **Completing** acknowledges the message. **Giving a job back** sends it
///   again, with its tries, its error and its time, then acknowledges the
///   message it came in. **Passing it over** does the same, without the try
///   that the claim counted.
/// - **A worker that is too late** changes nothing: its job is back in the
///   queue already. So is the job of a channel that closed, and giving it
///   back is then an error, rather than a second copy.
/// - **Every message is confirmed** by the broker before the call that sent
///   it returns, and one that no queue takes is an error.
///
/// - **Sending and taking use two connections.** A broker short of memory
///   or disk blocks every connection that publishes, and reads nothing more
///   from it, so claims, acknowledgements and rejects have a connection of
///   their own, which never publishes, and keep emptying the queue.
///
/// Leases live in this process: a claim is completed or given back by the
/// queue that made it, as the worker does. Dead jobs are not kept here: they
/// stay in Postgres, whatever the queue. The URL may hold a password, so
/// this has no `Debug`.
pub struct RabbitJobQueue {
    program: String,
    url: String,
    queue: String,
    clock: Arc<dyn Clock>,
    publisher: Link,
    consumer: Link,
    leases: Leases,
}

/// One connection to the broker, for one role, opened again when it
/// closes. The consumer's is opened at the first claim, or the first count
/// of what waits, so a server that only queues jobs holds one connection,
/// unless it exports metrics.
struct Link {
    role: Role,
    session: tokio::sync::Mutex<Option<Arc<Session>>>,
}

impl Link {
    fn new(role: Role) -> Self {
        Self {
            role,
            session: tokio::sync::Mutex::new(None),
        }
    }
}

/// What a connection is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Role {
    /// Sends jobs, and waits for the broker to confirm each.
    Publish,
    /// Takes jobs, acknowledges them and gives them back.
    Consume,
}

impl Role {
    fn name(self) -> &'static str {
        match self {
            Self::Publish => "publish",
            Self::Consume => "consume",
        }
    }
}

/// The deliveries held for claims, by their lease's token.
type Leases = Arc<Mutex<HashMap<String, Held>>>;

/// A delivery held for a claim.
struct Held {
    acker: Acker,
    /// Gives the delivery back when the lease runs out.
    timer: AbortHandle,
}

/// What a delivery brings a claim.
enum Taken {
    /// Boxed: a job is far larger than the other answers.
    Job(Box<ClaimedJob>),
    /// A message that holds no job, which is rejected.
    Nothing,
    /// A job that came before its time, sent again. The broker would hand
    /// it straight back, so the claim ends.
    Early,
}

impl RabbitJobQueue {
    /// Connects to the broker at `url` (`amqp://` or `amqps://`), and
    /// declares `queue` as a durable quorum queue unless it exists. A queue
    /// of that name of another type is an error. The broker lists the
    /// connections as `program`'s. `clock` says whether a job is due.
    pub async fn connect(
        program: impl Into<String>,
        url: impl Into<String>,
        queue: impl Into<String>,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, AppError> {
        let jobs = Self::new(program, url, queue, clock);
        // Declares the queue, and checks its type, before the server starts.
        jobs.session(&jobs.publisher).await?;
        Ok(jobs)
    }

    /// The same queue, without reaching the broker until it is first used:
    /// for a process that may never queue or claim a job, which then starts
    /// while the broker is down. The first call connects and declares the
    /// queue, and fails as [`connect`](Self::connect) would.
    pub fn new(
        program: impl Into<String>,
        url: impl Into<String>,
        queue: impl Into<String>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            program: program.into(),
            url: url.into(),
            queue: queue.into(),
            clock,
            publisher: Link::new(Role::Publish),
            consumer: Link::new(Role::Consume),
            leases: Leases::default(),
        }
    }

    /// The session to use for `link`: its current one while its channel is
    /// open, or else a new one. The broker has put back every message that a
    /// closed channel held, and counted their tries.
    async fn session(&self, link: &Link) -> Result<Arc<Session>, AppError> {
        let mut current = link.session.lock().await;
        if let Some(session) = current.as_ref() {
            if session.channel.status().connected() {
                return Ok(Arc::clone(session));
            }
            tracing::warn!(
                queue = %self.queue,
                role = link.role.name(),
                "the channel to RabbitMQ closed; opening another"
            );
        }
        let fresh = Session::open(&self.program, &self.url, &self.queue, link.role);
        let fresh = Arc::new(fresh.await?);
        if let Some(stale) = current.replace(Arc::clone(&fresh)) {
            close(&stale.connection).await;
        }
        Ok(fresh)
    }

    /// [`publish`](Self::publish), given up on at `deadline`: the end of the
    /// lease of the delivery that the job replaces, which must go back by
    /// then, or of the claim that took it, which its worker waits for. A
    /// broker short of memory or disk holds a publisher until it recovers. A
    /// copy that the broker keeps after all runs too.
    async fn publish_by(&self, body: &Body, deadline: Timestamp) -> Result<(), AppError> {
        let left = (deadline - self.clock.now()).to_std().unwrap_or_default();
        tokio::time::timeout(left, self.publish(body))
            .await
            .map_err(|_| {
                AppError::internal(format!(
                    "RabbitMQ did not confirm a job within {}s",
                    left.as_secs()
                ))
            })?
    }

    /// Sends `body`, to be handed out at its time, and waits for the broker
    /// to confirm it.
    async fn publish(&self, body: &Body) -> Result<(), AppError> {
        let session = self.session(&self.publisher).await?;
        let payload = serde_json::to_vec(body).map_err(AppError::internal)?;
        let confirmation = session
            .channel
            .basic_publish(
                "".into(),
                self.queue.as_str().into(),
                // Returned, rather than dropped, if no queue takes it.
                BasicPublishOptions {
                    mandatory: true,
                    ..BasicPublishOptions::default()
                },
                &payload,
                properties(body, self.clock.now()),
            )
            .await
            .map_err(AppError::internal)?
            .await
            .map_err(AppError::internal)?;
        match confirmation {
            Confirmation::Ack(None) => Ok(()),
            Confirmation::Ack(Some(_)) => Err(AppError::internal(format!(
                "RabbitMQ has no queue named {}",
                self.queue
            ))),
            Confirmation::Nack(_) | Confirmation::NotRequested => Err(AppError::internal(format!(
                "RabbitMQ did not keep a job sent to {}",
                self.queue
            ))),
        }
    }

    /// What `delivery` brings a claim made at `now`, which must end by
    /// `ends`: a job, held until `lease_until`; nothing, if it holds no job;
    /// or the end of the claim, if its job came early.
    async fn take(
        &self,
        delivery: Delivery,
        now: Timestamp,
        lease_until: Timestamp,
        ends: Timestamp,
    ) -> Result<Taken, AppError> {
        let Ok(body) = serde_json::from_slice::<Body>(&delivery.data) else {
            tracing::error!(
                message.id = ?delivery.properties.message_id(),
                "a message on the job queue holds no job; it is rejected, to the queue's \
                 dead-letter exchange if a policy gives it one"
            );
            delivery
                .acker
                .reject(BasicRejectOptions { requeue: false })
                .await
                .map_err(AppError::internal)?;
            return Ok(Taken::Nothing);
        };
        let returned = times_back(&delivery.properties);
        if body.run_at > now {
            // The broker keeps a job until its time by its own clock, which
            // runs ahead of this server's; or it is older than 4.4, and
            // keeps none.
            let early = body.run_at - now;
            if early > DRIFT {
                tracing::warn!(
                    early_ms = early.num_milliseconds(),
                    "RabbitMQ handed out a job before its time: it keeps jobs that wait only \
                     from 4.4 on, so check its version, and its clock against this server's"
                );
            }
            // Sent again with the tries RabbitMQ counted, since it counts
            // from nothing for a new message; and before the message it came
            // in is acknowledged: if this stops in between, the job is there
            // twice rather than never. Given up on when the claim ends, too:
            // its worker waits for it.
            let body = body.tried(returned);
            if let Err(err) = self.publish_by(&body, lease_until.min(ends)).await {
                give_back(&delivery.acker).await;
                return Err(err);
            }
            delivery
                .acker
                .ack(BasicAckOptions::default())
                .await
                .map_err(AppError::internal)?;
            return Ok(Taken::Early);
        }
        let token = Uuid::now_v7().to_string();
        self.hold(token.clone(), delivery.acker, lease_until);
        Ok(Taken::Job(Box::new(ClaimedJob::new(
            body.into_job(lease_until, returned.saturating_add(1)),
            Lease::new(token),
        ))))
    }

    /// Takes messages one at a time into `claimed`, until it holds `limit`,
    /// no more are due, one comes before its time, or `ends` has come.
    async fn claim_into(
        &self,
        session: &Session,
        now: Timestamp,
        lease_until: Timestamp,
        ends: Timestamp,
        limit: u32,
        claimed: &mut Vec<ClaimedJob>,
    ) -> Result<(), AppError> {
        for _ in 0..limit {
            // Checked before each message is asked for, rather than given
            // up on while it comes: one that came after the claim stopped
            // waiting would stay unacknowledged until the channel closes.
            if self.clock.now() >= ends {
                tracing::warn!("a claim ran out of time; it keeps what it took");
                break;
            }
            let Some(message) = session
                .channel
                .basic_get(
                    self.queue.as_str().into(),
                    BasicGetOptions { no_ack: false },
                )
                .await
                .map_err(AppError::internal)?
            else {
                break;
            };
            match self.take(message.delivery, now, lease_until, ends).await? {
                Taken::Job(job) => claimed.push(*job),
                Taken::Nothing => {}
                Taken::Early => break,
            }
        }
        Ok(())
    }

    /// Holds `acker`'s delivery under `token` until `lease_until`, then
    /// gives it back, unless its claim ended first.
    fn hold(&self, token: String, acker: Acker, lease_until: Timestamp) {
        let left = (lease_until - self.clock.now())
            .to_std()
            .unwrap_or_default();
        let mut leases = self.leases.lock().unwrap_or_else(PoisonError::into_inner);
        // Started while the leases are locked, so that it finds its delivery.
        let timer = tokio::spawn(expire(Arc::clone(&self.leases), token.clone(), left));
        leases.insert(
            token,
            Held {
                acker,
                timer: timer.abort_handle(),
            },
        );
    }

    /// The delivery that `lease` holds, taken from its timer: none if the
    /// lease has run out.
    fn settle(&self, lease: &Lease) -> Option<Acker> {
        let held = self
            .leases
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(lease.as_str())?;
        held.timer.abort();
        Some(held.acker)
    }
}

#[async_trait]
impl JobQueue for RabbitJobQueue {
    async fn push(&self, job: &QueuedJob) -> Result<bool, AppError> {
        // A message each time, whatever else carries the job's id.
        self.publish(&Body::of(job, job.run_at(), job.last_error()))
            .await?;
        Ok(true)
    }

    async fn claim(
        &self,
        now: Timestamp,
        lease_until: Timestamp,
        limit: u32,
    ) -> Result<Vec<ClaimedJob>, AppError> {
        // Measured by this queue's clock, as its leases are.
        let ends =
            self.clock.now() + TimeDelta::from_std(CLAIM_BUDGET).map_err(AppError::internal)?;
        let session = self.session(&self.consumer).await?;
        let mut claimed = Vec::new();
        if let Err(err) = self
            .claim_into(&session, now, lease_until, ends, limit, &mut claimed)
            .await
        {
            // The jobs claimed before it failed go back at once, rather than
            // when their leases run out.
            for job in &claimed {
                if let Some(acker) = self.settle(job.lease()) {
                    give_back(&acker).await;
                }
            }
            return Err(err);
        }
        Ok(claimed)
    }

    async fn complete(&self, job: &ClaimedJob) -> Result<bool, AppError> {
        // A lease that ran out: the job is back in the queue, and runs again.
        let Some(acker) = self.settle(job.lease()) else {
            return Ok(false);
        };
        let acked = acker
            .ack(BasicAckOptions::default())
            .await
            .map_err(AppError::internal)?;
        if !acked {
            // Its channel closed: the job is back in the queue too.
            tracing::warn!("{}", channel_closed());
        }
        Ok(acked)
    }

    async fn retry(
        &self,
        job: &ClaimedJob,
        run_at: Timestamp,
        error: &str,
    ) -> Result<(), AppError> {
        self.send_back(job, &Body::retried(job.job(), run_at, error))
            .await
    }

    async fn pass_over(
        &self,
        job: &ClaimedJob,
        run_at: Timestamp,
        since: Option<Timestamp>,
    ) -> Result<(), AppError> {
        // A new message, which RabbitMQ counts from nothing, without the try
        // this claim counted.
        self.send_back(job, &Body::passed_over(job.job(), run_at, since))
            .await
    }

    async fn backlog(&self, _: Timestamp) -> Result<Backlog, AppError> {
        // On the connection that takes jobs, which the broker still answers
        // while it is short of memory or disk; and on a channel of its own,
        // which closes when it is dropped: the broker closes the channel of a
        // declaration that fails, and puts back the jobs that it held.
        let session = self.session(&self.consumer).await?;
        let channel = session
            .connection
            .create_channel()
            .await
            .map_err(AppError::internal)?;
        let queue = channel
            .queue_declare(
                self.queue.as_str().into(),
                // Passive: it asks about the queue, and never makes one.
                QueueDeclareOptions {
                    passive: true,
                    ..QueueDeclareOptions::default()
                },
                FieldTable::default(),
            )
            .await
            .map_err(AppError::internal)?;
        Ok(Backlog {
            due: queue.message_count().into(),
            longest_wait: None,
        })
    }
}

impl RabbitJobQueue {
    /// Ends `job`'s claim by sending `body`, the job as it goes back, then
    /// acknowledging the message it came in: what giving a job back and
    /// passing it over share.
    async fn send_back(&self, job: &ClaimedJob, body: &Body) -> Result<(), AppError> {
        // A lease that ran out: the job is back in the queue already.
        let Some(acker) = self.settle(job.lease()) else {
            return Ok(());
        };
        // Its channel closed: RabbitMQ has put the job back already, and
        // counted the try. Sending it as well would queue it twice.
        if !acker.usable() {
            return Err(channel_closed());
        }
        // Sent before the message it came in is acknowledged: if this stops
        // in between, the job runs twice rather than never. Given up on when
        // the lease runs out, opening a connection included, so that the
        // delivery goes back then, as it would had this not been called.
        let lease_until = job.job().run_at();
        if let Err(err) = self.publish_by(body, lease_until).await {
            // Held for the rest of its lease, if any is left.
            self.hold(job.lease().as_str().to_owned(), acker, lease_until);
            return Err(err);
        }
        let acked = acker
            .ack(BasicAckOptions::default())
            .await
            .map_err(AppError::internal)?;
        if !acked {
            tracing::warn!(
                due_at = %body.run_at,
                "the channel that a job came on closed while it was sent again: RabbitMQ has \
                 put it back as well, so it runs now, and again when it is due"
            );
        }
        Ok(())
    }
}

/// A connection to the broker, and the one channel used on it.
struct Session {
    connection: Connection,
    channel: Channel,
}

impl Session {
    async fn open(program: &str, url: &str, queue: &str, role: Role) -> Result<Self, AppError> {
        let properties = ConnectionProperties::default()
            .with_connection_name(format!("{program} jobs ({})", role.name()).into());
        let broker = broker(url)?;
        let connection =
            tokio::time::timeout(CONNECT_TIMEOUT, Connection::connect_uri(broker, properties))
                .await
                .map_err(|_| {
                    AppError::internal(format!(
                        "RabbitMQ did not answer within {}s",
                        CONNECT_TIMEOUT.as_secs()
                    ))
                })?
                .map_err(AppError::internal)?;
        match Self::channel(&connection, queue, role).await {
            Ok(channel) => Ok(Self {
                connection,
                channel,
            }),
            Err(err) => {
                close(&connection).await;
                Err(AppError::internal(err))
            }
        }
    }

    /// A channel for `role`, after declaring `queue`. The broker confirms
    /// every message sent on a channel that publishes.
    async fn channel(connection: &Connection, queue: &str, role: Role) -> lapin::Result<Channel> {
        let channel = connection.create_channel().await?;
        if role == Role::Publish {
            channel
                .confirm_select(ConfirmSelectOptions::default())
                .await?;
        }
        let mut arguments = FieldTable::default();
        arguments.insert(
            "x-queue-type".into(),
            AMQPValue::LongString("quorum".into()),
        );
        channel
            .queue_declare(
                queue.into(),
                QueueDeclareOptions {
                    durable: true,
                    ..QueueDeclareOptions::default()
                },
                arguments,
            )
            .await?;
        Ok(channel)
    }
}

/// The broker at `url`, with [`HEARTBEAT_SECS`] unless `url` sets another.
fn broker(url: &str) -> Result<AMQPUri, AppError> {
    let mut uri = url.parse::<AMQPUri>().map_err(AppError::internal)?;
    uri.query.heartbeat.get_or_insert(HEARTBEAT_SECS);
    Ok(uri)
}

/// Gives back the delivery that `token` leases once `left` has passed,
/// unless its claim ended first. RabbitMQ counts each message it has back,
/// so the try that never ended counts.
async fn expire(leases: Leases, token: String, left: Duration) {
    tokio::time::sleep(left).await;
    let held = leases
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&token);
    if let Some(held) = held
        && let Err(err) = held
            .acker
            .reject(BasicRejectOptions { requeue: true })
            .await
    {
        tracing::warn!(
            error = %err,
            "could not give back a job whose lease ran out: RabbitMQ puts it back when its \
             channel closes"
        );
    }
}

/// Puts a delivery back in the queue at once, rather than when its lease
/// runs out. RabbitMQ counts it, as it counts each message it has back, so
/// the job loses a try that never began: only a claim that failed does this.
async fn give_back(acker: &Acker) {
    if let Err(err) = acker
        .nack(BasicNackOptions {
            requeue: true,
            multiple: false,
        })
        .await
    {
        tracing::warn!(
            error = %err,
            "could not give back a job: RabbitMQ puts it back when its channel closes"
        );
    }
}

/// The error of a claim whose channel closed before its try ended.
fn channel_closed() -> AppError {
    AppError::internal(
        "the channel that a job came on closed before its try ended: RabbitMQ has put the \
         job back, and it runs again",
    )
}

/// Closes `connection`, if it is open. The broker puts back every message
/// that its channels held.
async fn close(connection: &Connection) {
    if connection.status().connected()
        && let Err(err) = connection.close(200, "".into()).await
    {
        tracing::debug!(error = %err, "could not close a connection to RabbitMQ");
    }
}

/// The properties to send `body` with at `now`: JSON, persistent, and kept
/// by the queue until its time if that is later.
fn properties(body: &Body, now: Timestamp) -> BasicProperties {
    let properties = BasicProperties::default()
        .with_content_type("application/json".into())
        // Persistent, as a quorum queue keeps every message anyway.
        .with_delivery_mode(2)
        .with_message_id(body.id().to_string().into());
    if body.run_at <= now {
        return properties;
    }
    let mut headers = FieldTable::default();
    headers.insert(
        DELIVERY_TIME.into(),
        AMQPValue::LongLongInt(body.run_at.timestamp_millis()),
    );
    properties.with_headers(headers)
}

/// How often RabbitMQ has had the message back. Absent on its first
/// delivery.
fn times_back(properties: &BasicProperties) -> u32 {
    let count = match properties
        .headers()
        .as_ref()
        .and_then(|headers| headers.inner().get(ACQUIRED_COUNT))
    {
        Some(AMQPValue::ShortShortUInt(n)) => i64::from(*n),
        Some(AMQPValue::ShortShortInt(n)) => i64::from(*n),
        Some(AMQPValue::ShortUInt(n)) => i64::from(*n),
        Some(AMQPValue::ShortInt(n)) => i64::from(*n),
        Some(AMQPValue::LongUInt(n)) => i64::from(*n),
        Some(AMQPValue::LongInt(n)) => i64::from(*n),
        Some(AMQPValue::LongLongInt(n)) => *n,
        _ => 0,
    };
    u32::try_from(count.max(0)).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests {
    use jobs_domain::JobId;
    use kernel::SystemClock;
    use lapin::options::QueueDeleteOptions;

    use super::*;

    /// A broker address where nothing listens.
    fn nowhere() -> String {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
        let port = listener.local_addr().expect("its address").port();
        drop(listener);
        format!("amqp://127.0.0.1:{port}")
    }

    #[tokio::test]
    async fn a_queue_made_with_new_reaches_the_broker_only_when_first_used() {
        let jobs = RabbitJobQueue::new("tests", nowhere(), "jobs", Arc::new(SystemClock));

        let now = Timestamp::now();
        let job = QueuedJob::new(
            JobId::from_uuid(Uuid::nil()),
            "files:DeleteContent",
            "{}",
            now,
            now,
            None,
        );
        assert!(jobs.push(&job).await.is_err(), "the broker is down");
        assert!(
            RabbitJobQueue::connect("tests", nowhere(), "jobs", Arc::new(SystemClock))
                .await
                .is_err(),
            "connect reaches it at once"
        );
    }

    #[test]
    fn a_broker_that_says_nothing_is_given_up_on_within_25_seconds_unless_the_url_says_otherwise() {
        let heartbeat = |url| broker(url).expect("a broker's URL").query.heartbeat;

        assert_eq!(heartbeat("amqp://localhost"), Some(10));
        assert_eq!(heartbeat("amqps://localhost/jobs?heartbeat=20"), Some(20));
    }

    /// The heartbeat that [`broker`] gives is the connection's.
    #[tokio::test]
    #[ignore = "needs RabbitMQ on localhost:5672 (docker compose up -d); run with --include-ignored"]
    async fn a_connection_has_the_heartbeat_it_asks_for() {
        for (query, heartbeat) in [("", 10), ("?heartbeat=20", 20)] {
            let url = format!("amqp://bento:bento@localhost:5672{query}");
            let queue = format!("rabbitmq-{}", Uuid::now_v7());

            let session = Session::open("tests", &url, &queue, Role::Consume)
                .await
                .expect("RabbitMQ");

            let given = session.connection.configuration().heartbeat();
            session
                .channel
                .queue_delete(queue.as_str().into(), QueueDeleteOptions::default())
                .await
                .expect("the queue is deleted");
            assert_eq!(given, heartbeat, "{url}");
        }
    }

    fn body(run_at: Timestamp) -> Body {
        let job = QueuedJob::new(
            JobId::from_uuid(Uuid::nil()),
            "files:DeleteContent",
            "{}",
            run_at,
            run_at,
            None,
        );
        Body::of(&job, run_at, None)
    }

    #[test]
    fn a_job_that_waits_is_sent_with_its_time_and_a_due_one_without() {
        let now = Timestamp::UNIX_EPOCH + TimeDelta::days(1);
        let later = now + TimeDelta::milliseconds(1_500);

        let waits = properties(&body(later), now);
        let due = properties(&body(now), now);

        assert_eq!(
            waits
                .headers()
                .as_ref()
                .and_then(|headers| headers.inner().get(DELIVERY_TIME)),
            Some(&AMQPValue::LongLongInt(later.timestamp_millis()))
        );
        assert_eq!(due.headers(), &None);
        for sent in [&waits, &due] {
            assert_eq!(
                (
                    sent.content_type().as_ref().map(|value| value.as_str()),
                    sent.delivery_mode(),
                    sent.message_id().as_ref().map(|value| value.as_str())
                ),
                (
                    Some("application/json"),
                    &Some(2),
                    Some("00000000-0000-0000-0000-000000000000")
                )
            );
        }
    }

    #[test]
    fn the_tries_rabbitmq_counted_are_read_from_any_integer() {
        let with = |value| {
            let mut headers = FieldTable::default();
            headers.insert(ACQUIRED_COUNT.into(), value);
            BasicProperties::default().with_headers(headers)
        };

        assert_eq!(times_back(&BasicProperties::default()), 0, "the first");
        assert_eq!(times_back(&with(AMQPValue::LongLongInt(3))), 3);
        assert_eq!(times_back(&with(AMQPValue::LongInt(2))), 2);
        assert_eq!(times_back(&with(AMQPValue::ShortShortUInt(1))), 1);
        assert_eq!(times_back(&with(AMQPValue::LongLongInt(-1))), 0);
        assert_eq!(
            times_back(&with(AMQPValue::LongLongInt(i64::MAX))),
            u32::MAX
        );
        assert_eq!(
            times_back(&with(AMQPValue::LongString("2".into()))),
            0,
            "not a count"
        );
    }
}
