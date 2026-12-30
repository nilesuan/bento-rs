use std::sync::Arc;

use async_trait::async_trait;
use aws_sdk_sqs::{
    Client,
    operation::delete_message::DeleteMessageError,
    types::{Message, MessageSystemAttributeName, QueueAttributeName},
};
use jobs_domain::{Backlog, ClaimedJob, JobQueue, Lease, QueuedJob};
use kernel::{AppError, Clock, TimeDelta, Timestamp};
use platform::crypto::ModuleKeys;
use tokio::time::{Instant, timeout_at};

use crate::{
    CLAIM_BUDGET,
    message::{Body, Taken, Unread, aside},
    patience::{LeftToOthers, Patience},
};

/// The longest SQS delays a message before it can be received: 15 minutes.
const LONGEST_DELAY_SECS: i64 = 900;
/// The longest SQS hides a message it has handed out: 12 hours.
const LONGEST_VISIBILITY_SECS: i64 = 43_200;
/// The most messages one receive hands out.
const MOST_PER_RECEIVE: u32 = 10;
/// How long a receive waits when no message is there. Waiting at all is
/// long polling, which asks every SQS server; a short poll asks only some,
/// and can miss a message.
const RECEIVE_WAIT_SECS: i32 = 1;

/// What a claim that ran out of [`CLAIM_BUDGET`] before it took a job
/// fails with.
fn out_of_time() -> AppError {
    AppError::internal(format!(
        "SQS did not answer a claim within {}s",
        CLAIM_BUDGET.as_secs()
    ))
}

/// A job queue on Amazon SQS, or on another service with its API, such as
/// ElasticMQ or LocalStack. The queue must be a standard queue: FIFO queues
/// cannot delay one message.
///
/// Each job is a message, whose body holds the job as JSON, encrypted with the
/// module's key (ADR 0184). One that does not open is sent again as it is, due
/// in a quarter of an hour, or in a minute where the key for it may come, then
/// after twice as long each time, up to that; and logged each time. So it
/// costs no try, no redrive policy moves it away, and it never grows old. One
/// that holds no job comes back when its lease runs out, until the queue's
/// redrive policy moves it away.
///
/// - **A claim** takes 45 seconds at most, retries included. It receives
///   messages, which SQS hides for the lease (their visibility timeout). For
///   a second, it takes others in place of jobs that do not open. A
///   job's tries are those made before its message was sent, which the
///   message holds, and the times SQS has handed the message out since,
///   which counts the tries whose worker stopped.
/// - **Completing** deletes the message. **Giving a job back** sends it
///   again, with its tries, its error and its wait, then deletes the message
///   it came in. **Passing it over** does the same, without the try that
///   the claim counted.
/// - **SQS delays a message 15 minutes at most.** A job due later arrives
///   early. It is sent again for the rest of its wait, which costs no try.
/// - **A worker that is too late** may still delete the message, after a
///   try that succeeded, or send the job once more.
///
/// Dead jobs are not kept here: they stay in Postgres, whatever the queue.
pub struct SqsJobQueue {
    client: Client,
    queue_url: String,
    clock: Arc<dyn Clock>,
    keys: ModuleKeys,
    others: LeftToOthers,
}

impl SqsJobQueue {
    /// The queue at `queue_url`, reached through `client`. `clock` says how
    /// long a job has left to wait. `keys` encrypt what the jobs carry: the
    /// module's own, for the columns of [`ENCRYPTED`](crate::ENCRYPTED).
    pub fn new(
        client: Client,
        queue_url: impl Into<String>,
        clock: Arc<dyn Clock>,
        keys: ModuleKeys,
    ) -> Self {
        Self {
            client,
            queue_url: queue_url.into(),
            clock,
            keys,
            others: LeftToOthers::default(),
        }
    }

    /// The queue at `queue_url`, with the AWS settings of the environment,
    /// as every AWS SDK reads them: credentials and region from
    /// environment variables, a profile, or the instance, task or pod role;
    /// and `AWS_ENDPOINT_URL_SQS` for a service other than AWS.
    pub async fn from_env(
        queue_url: impl Into<String>,
        clock: Arc<dyn Clock>,
        keys: ModuleKeys,
    ) -> Self {
        let config = aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await;
        Self::new(Client::new(&config), queue_url, clock, keys)
    }

    async fn send(&self, body: &Body) -> Result<(), AppError> {
        let message = body.to_message(&self.keys).await?;
        self.send_message(message.into_bytes(), body.run_at).await
    }

    /// Sends `message`, which holds a job, to arrive at `due`, or after the
    /// longest that SQS delays one.
    async fn send_message(&self, message: Vec<u8>, due: Timestamp) -> Result<(), AppError> {
        let message = String::from_utf8(message).map_err(AppError::internal)?;
        self.client
            .send_message()
            .queue_url(&self.queue_url)
            .message_body(message)
            .delay_seconds(delay_secs(due - self.clock.now()))
            .send()
            .await
            .map_err(AppError::internal)?;
        Ok(())
    }

    async fn delete(&self, receipt: &str) -> Result<(), AppError> {
        match self
            .client
            .delete_message()
            .queue_url(&self.queue_url)
            .receipt_handle(receipt)
            .send()
            .await
        {
            Ok(_) => Ok(()),
            // The lease ran out, and SQS has handed the message out again.
            Err(err)
                if err
                    .as_service_error()
                    .is_some_and(DeleteMessageError::is_receipt_handle_is_invalid) =>
            {
                Ok(())
            }
            Err(err) => Err(AppError::internal(err)),
        }
    }

    /// What `message` brings a claim, at `now`, whose lease ends at
    /// `lease_until`.
    async fn take(
        &self,
        message: &Message,
        now: Timestamp,
        lease_until: Timestamp,
        patience: &mut Patience<'_>,
    ) -> Result<Taken, AppError> {
        let Some(receipt) = message.receipt_handle() else {
            return Ok(Taken::Nothing);
        };
        // How often SQS has handed the message out, this time included.
        let handed_out = message
            .attributes()
            .and_then(|attributes| {
                attributes.get(&MessageSystemAttributeName::ApproximateReceiveCount)
            })
            .and_then(|count| count.parse::<u32>().ok())
            .unwrap_or(1);
        let text = message.body().unwrap_or_default().as_bytes();
        let body = match Body::read(text, patience).await {
            Ok(body) => body,
            Err(Unread::NoJob) => {
                tracing::error!(
                    message.id = message.message_id(),
                    "a message on the job queue holds no job; it comes back when its lease \
                     runs out, until the queue's redrive policy moves it away"
                );
                return Ok(Taken::Nothing);
            }
            // SQS would bring it back by itself, but counts that as a try: a
            // job that waits for its key would have none left once that is
            // there. So a new message takes its place, with the tries from
            // before this look.
            Err(Unread::Closed { id, kind, why }) => {
                why.log(id, &kind);
                patience.met_others |= why.only_here;
                let aside = aside(text, handed_out.saturating_sub(1), &why);
                let sending = self.send_message(aside, now + why.aside_for);
                let sent = match patience.sent(sending).await {
                    Ok(()) => self.delete(receipt).await,
                    Err(err) => Err(err),
                };
                if let Err(err) = sent {
                    tracing::warn!(
                        error = ?err,
                        job.id = %id,
                        "a job that does not open could not be sent again; it comes back when \
                         its lease runs out"
                    );
                }
                return Ok(Taken::aside(id, &why));
            }
        };
        if body.run_at > now {
            let anew = patience.anew(&body, text.to_vec()).await;
            self.send_message(anew, body.run_at).await?;
            self.delete(receipt).await?;
            return Ok(Taken::Early);
        }
        Ok(Taken::Job(Box::new(ClaimedJob::new(
            body.into_job(lease_until, handed_out),
            Lease::new(receipt),
        ))))
    }
}

#[async_trait]
impl JobQueue for SqsJobQueue {
    async fn push(&self, job: &QueuedJob) -> Result<bool, AppError> {
        // A message each time, whatever else carries the job's id.
        self.send(&Body::of(job, job.run_at(), job.last_error()))
            .await?;
        Ok(true)
    }

    async fn claim(
        &self,
        now: Timestamp,
        lease_until: Timestamp,
        limit: u32,
    ) -> Result<Vec<ClaimedJob>, AppError> {
        let mut claimed = Vec::new();
        let mut patience = Patience::new(&self.keys);
        // Every request of the claim, retries included, ends by then.
        let deadline = Instant::now() + CLAIM_BUDGET;
        let started = self.clock.now();
        // For the jobs, and for what brings none and is not passed.
        let mut places = self.others.places(now, limit);
        // One receive for each ten jobs wanted, at most, but for those that
        // brought jobs that the claim passes: a job that arrives early takes
        // a place without a claim, and waits for the next.
        let mut left = places.div_ceil(MOST_PER_RECEIVE);
        'receive: while left > 0 {
            let wanted = places.min(MOST_PER_RECEIVE);
            // What is left of the lease when this receive is sent: SQS hides
            // a message from when it hands it out, so a receive sent later
            // in the claim hides its messages for less.
            let hidden = visibility_secs(lease_until - self.clock.now());
            if wanted == 0 || hidden == 0 {
                break;
            }
            let receive = self
                .client
                .receive_message()
                .queue_url(&self.queue_url)
                .max_number_of_messages(i32::try_from(wanted).map_err(AppError::internal)?)
                .visibility_timeout(hidden)
                .wait_time_seconds(RECEIVE_WAIT_SECS)
                .message_system_attribute_names(MessageSystemAttributeName::ApproximateReceiveCount)
                .send();
            let received = match timeout_at(deadline, receive)
                .await
                .map_err(|_| out_of_time())
                .and_then(|result| result.map_err(AppError::internal))
            {
                Ok(received) => received,
                Err(err) if claimed.is_empty() => return Err(err),
                // The jobs already received are hidden, and counted as
                // tried: they run now rather than come back after the lease.
                Err(err) => {
                    tracing::warn!(error = ?err, "a receive failed; the claim keeps what it took");
                    break;
                }
            };
            let messages = received.messages();
            // A job that has fallen due since the claim began is not early.
            let now = now + (self.clock.now() - started);
            let mut passed = false;
            for message in messages {
                // One message that cannot be sent on does not cost the
                // others their claim: it comes back when its lease runs out.
                let taken = self.take(message, now, lease_until, &mut patience);
                match timeout_at(deadline, taken).await {
                    Ok(Ok(Taken::Job(job))) => {
                        claimed.push(*job);
                        places = places.saturating_sub(1);
                    }
                    Ok(Ok(Taken::Closed(id))) => passed |= patience.passes(id),
                    Ok(Ok(Taken::Nothing)) => places = places.saturating_sub(1),
                    Ok(Ok(Taken::Early)) => {}
                    Ok(Err(err)) => tracing::warn!(
                        error = %err,
                        message.id = message.message_id(),
                        "a job that arrived early could not be sent again; it comes back when \
                         its lease runs out"
                    ),
                    // The messages of this receive not taken yet come back
                    // when their lease runs out.
                    Err(_) if claimed.is_empty() => return Err(out_of_time()),
                    Err(_) => {
                        tracing::warn!("a claim ran out of time; it keeps what it took");
                        break 'receive;
                    }
                }
            }
            // SQS may hand out fewer than there are. The jobs that the claim
            // holds do not wait for it to say so, which takes a second.
            let all = messages.len() < wanted as usize;
            if all && !(passed && claimed.is_empty()) {
                break;
            }
            if !passed {
                left -= 1;
            }
        }
        self.others.learn(now, patience.met_others, claimed.len());
        Ok(claimed)
    }

    /// SQS cannot tell a lease that ran out from one that holds: deleting
    /// with an old receipt may succeed. So this says `true`, whatever it
    /// removed.
    async fn complete(&self, job: &ClaimedJob) -> Result<bool, AppError> {
        self.delete(job.lease().as_str()).await?;
        Ok(true)
    }

    async fn retry(
        &self,
        job: &ClaimedJob,
        run_at: Timestamp,
        error: &str,
    ) -> Result<(), AppError> {
        // Sent before the message is deleted: if this stops in between, the
        // job runs twice rather than never.
        self.send(&Body::retried(job.job(), run_at, error)).await?;
        self.delete(job.lease().as_str()).await
    }

    async fn pass_over(
        &self,
        job: &ClaimedJob,
        run_at: Timestamp,
        since: Option<Timestamp>,
    ) -> Result<(), AppError> {
        // A new message, which SQS counts from nothing, without the try
        // this claim counted. Sent first, as for a retry.
        self.send(&Body::passed_over(job.job(), run_at, since))
            .await?;
        self.delete(job.lease().as_str()).await
    }

    async fn backlog(&self, _: Timestamp) -> Result<Backlog, AppError> {
        // The messages that a receive could take now: SQS counts those that
        // are delayed, and those that a claim hides, apart.
        let answer = self
            .client
            .get_queue_attributes()
            .queue_url(&self.queue_url)
            .attribute_names(QueueAttributeName::ApproximateNumberOfMessages)
            .send()
            .await
            .map_err(AppError::internal)?;
        let due = answer
            .attributes()
            .and_then(|counts| counts.get(&QueueAttributeName::ApproximateNumberOfMessages))
            .ok_or_else(|| AppError::internal("SQS did not say how many messages wait"))?;
        Ok(Backlog {
            due: due.parse().map_err(AppError::internal)?,
            longest_wait: None,
        })
    }
}

/// `wait`, in the whole seconds SQS counts in, rounded up, so that a
/// message never arrives before its time.
fn whole_secs(wait: TimeDelta) -> i64 {
    let millis = wait.num_milliseconds();
    millis.div_euclid(1_000) + i64::from(millis.rem_euclid(1_000) > 0)
}

/// How long to hide a message handed out now, for a lease that has `left`
/// to run: in whole seconds, rounded up so that it never comes back before
/// the lease ends, and as much as SQS hides a message. Nothing once the
/// lease has run out.
fn visibility_secs(left: TimeDelta) -> i32 {
    // Within 0..=43_200, so it fits.
    whole_secs(left).clamp(0, LONGEST_VISIBILITY_SECS) as i32
}

/// The delay to send a message with, to be received after `wait`: as much
/// of it as SQS delays a message.
fn delay_secs(wait: TimeDelta) -> i32 {
    // Within 0..=900, so it fits.
    whole_secs(wait).clamp(0, LONGEST_DELAY_SECS) as i32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_round_up_to_whole_seconds_up_to_fifteen_minutes() {
        let delay = |millis| delay_secs(TimeDelta::milliseconds(millis));

        assert_eq!(
            [
                delay(-5_000),
                delay(0),
                delay(1),
                delay(1_000),
                delay(1_001)
            ],
            [0, 0, 1, 1, 2]
        );
        assert_eq!(delay(15 * 60 * 1_000), 900);
        assert_eq!(delay(60 * 60 * 1_000), 900, "the rest comes later");
    }

    #[test]
    fn a_message_is_hidden_until_the_lease_ends_up_to_twelve_hours() {
        let hidden = |millis| visibility_secs(TimeDelta::milliseconds(millis));

        assert_eq!(
            [
                hidden(-1),
                hidden(0),
                hidden(1),
                hidden(2_999),
                hidden(3_000)
            ],
            [0, 0, 1, 3, 3]
        );
        assert_eq!(hidden(13 * 60 * 60 * 1_000), 43_200);
    }
}
