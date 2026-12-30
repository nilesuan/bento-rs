# 0020. Let jobs wait in SQS, and have every queue promise only what all of them keep

- Status: accepted
- Date: 2026-12-05
- Amended by [0040](0040-leave-a-newer-releases-jobs-and-built-ins.md): every queue can give a job back untried, recording since when workers have passed it over (`JobQueue::pass_over`)
- Amended by [0086](0086-let-a-job-be-unique-by-a-key.md): every queue carries the hash of the key a job is unique by, and gives it back with each claim; the keys themselves stay in Postgres
- Amended by [0112](0112-measure-the-backlogs-of-jobs-and-of-email.md): every queue says how many of its jobs are due, and for how long the first has waited, if it can tell (`JobQueue::backlog`). SQS's count is approximate, it cannot tell the wait, and asking it takes `sqs:GetQueueAttributes`
- Amended by [0184](0184-encrypt-personal-data-and-find-it-by-a-fingerprint.md): a message holds what its job carries, and why it failed, encrypted

## Context

[ADR 0019](0019-background-jobs.md) put the job queue behind a port, `JobQueue`, so that SQS or RabbitMQ could take Postgres' place by passing the port's contract. That contract was written against Postgres, and it asked for more than a broker can keep:

- **Order.** Jobs were claimed in the order they fell due. An SQS standard queue hands out messages in no set order.
- **Deduplication.** Pushing a job twice kept the first. SQS standard queues have none.
- **Late workers.** A worker whose lease ran out changed nothing. SQS deletes a message with the receipt of its latest receive. A delete with an earlier receipt "succeeds, but the message might not be deleted" ([SQS developer guide](https://docs.aws.amazon.com/AWSSimpleQueueService/latest/SQSDeveloperGuide/sqs-queue-message-identifiers.html)).
- **Time.** The checks told Postgres what time it was and jumped minutes ahead. A broker keeps its own clock.

SQS has limits that shape an adapter:

- it delays a message 15 minutes at most;
- it hides a received message 12 hours at most;
- it counts how often it has handed a message out (`ApproximateReceiveCount`);
- a message cannot change once sent.

Alternatives:

- **Keep the contract, and let SQS fail it.** Then SQS would break rule 12: an adapter that behaves differently may not replace another.
- **A contract for each adapter.** The point of one contract is that passing it makes adapters interchangeable.
- **SQS FIFO queues.** They deduplicate for 5 minutes and keep order within a group. But they cannot delay one message, only the whole queue, so there could be no backoff.
- **Give a job back by hiding its message for the wait**, as Laravel's SQS driver does. It is one call and leaves no copy. But the message cannot change, so the error of the try would be lost. The error is what an admin reads when a job's last try never ended.
- **A client of our own** over SQS's JSON protocol, with request signing. It would have to read credentials as the AWS SDKs do: environment variables, profiles, and instance, task, pod and web-identity roles.
- **LocalStack** for development and CI. It emulates most of AWS in one large image. ElasticMQ implements the SQS API alone.

## Decision

- **`JobQueue` promises only what Postgres, SQS and memory all keep:**
  - a job is never claimed before its time;
  - a claim leases its jobs, and as a rule no other claim takes them until the lease runs out. Postgres and memory keep the rule always; a standard SQS queue now and then hands one message out twice at once, so a job may run twice at the same time;
  - then the job comes back, and the try that never ended counts;
  - a job given back is due at its time, with its tries and the error of its last try;
  - a completed job is gone.
- **Delivery is at least once:**
  - a job pushed twice may run twice;
  - so may a job whose worker was too slow. A queue may ignore what that worker does with its claim, or apply it, but never loses the job. Its `complete` follows a try that succeeded, and its `retry` at most runs the job once more;
  - order is best effort, and a claim may take fewer jobs than are due.
- **The contract** (`modules/jobs/infrastructure/tests/contract.rs`) gives each check a queue and its time. Memory and Postgres are told the time, which moves on at once. SQS keeps its own, so its checks wait, with a 3-second lease.
- **`JOBS_QUEUE=sqs`** puts jobs in the standard queue at `JOBS_SQS_QUEUE_URL`. A FIFO queue is refused at startup. The adapter, `SqsJobQueue`:
  - **Messages:** each job is a message, whose JSON body holds the job and the tries made before it was sent. SQS's receive count adds the tries since, those whose worker stopped among them.
  - **Claims:** one receive takes up to 10 messages. It waits a second when the queue is empty: long polling, which asks every SQS server, where a short poll can miss a message. Each receive hides its messages for what is left of the lease when it is sent, rounded up to a whole second. A message that cannot be dealt with, or a receive that fails, leaves the jobs already taken in the claim.
  - **Giving a job back** sends it again, with its tries, its error and its wait, then deletes the message it came in. If the worker stops in between, the job runs twice rather than never.
  - **Long waits:** a job due more than 15 minutes ahead arrives early, and is sent again for the rest of its wait. That costs no try.
  - **Foreign messages:** one that holds no job is logged and left alone, for the queue's redrive policy to move.
  - **The SDK:** it uses the AWS SDK (`aws-config`, `aws-sdk-sqs`), at the releases that build on Rust 1.94, without its legacy hyper 0.14 client.
- **A try takes 11 hours at most** (`jobs_domain::LONGEST_TIMEOUT`), checked when the server starts: SQS hides a message for 12 hours at most, and a lease is the longest timeout and a minute.
- **Payloads are at most 64 KiB**, checked when a job is queued, so that every queue takes every job. SQS takes messages of up to 1 MiB ([since August 2025](https://aws.amazon.com/about-aws/whats-new/2025/08/amazon-sqs-max-payload-size-1mib/)), and bills each 64 KiB as a request.
- **Dead jobs stay in Postgres**, whatever the queue, and so does the admin API.
- **ElasticMQ** runs in `docker-compose.yml` with a `bento-jobs` queue, and in CI, where the SQS checks make queues of their own.

## Consequences

- Jobs can wait in SQS with no change to modules, handlers, the worker or the admin API.
- Postgres still keeps more than the port promises: it keeps order, deduplicates, and ignores late workers. Code must not count on any of it.
- With SQS, a job's tries come from a count that SQS calls approximate. A try more or less is possible.
- Whoever can send to the queue can have a worker run any job with any payload, such as removing a file's content, as whoever can write to the `jobs` schema can. The queue's policy must let only bento's roles send to it.
- Switching queues moves no jobs: a worker on the old queue runs until it is empty.
- A redrive policy on the queue must allow more receives than any kind of job has tries. Otherwise SQS moves a job to its own dead-letter queue before the job has had them all, and admins never see it.
- A message not received within the queue's retention period (4 days by default) is lost. Retries and long waits send new messages, so only a backlog that old is at risk.
- The AWS SDK adds 30 crates to the build.
- The SQS checks take a few seconds of real time, against ElasticMQ.
- RabbitMQ, or another broker, is one more adapter that passes the same contract.
