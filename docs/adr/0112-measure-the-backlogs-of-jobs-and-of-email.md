# 0112. Measure the backlogs of jobs and of email, from every process that runs or queues them

- Status: accepted
- Date: 2026-12-23
- Amends [0017](0017-observability.md), [0019](0019-background-jobs.md), [0020](0020-jobs-on-sqs.md) and [0021](0021-jobs-on-rabbitmq.md)

## Context

Nothing measured what waits. `jobs.try.duration` counts the tries that have run, so when no worker runs, or too few do, it says less, not more, while emails, erasures and the removal of files wait. Dead jobs wait for an admin, and nothing said how many there were unless someone listed them.

Jobs wait in Postgres, SQS or RabbitMQ, and each can say something else of what it holds. As their documentation had it on 2026-12-23:

| Queue | How many jobs are due | For how long the first has waited |
|---|---|---|
| Postgres | A count of the rows that are due, which an index holds | The row that is due the longest says when it fell due |
| SQS | [`ApproximateNumberOfMessages`](https://docs.aws.amazon.com/AWSSimpleQueueService/latest/APIReference/API_GetQueueAttributes.html), the messages "available for retrieval", counts neither those that are delayed nor those that a worker holds. It is approximate, and may be a minute or more behind | Its API does not say. CloudWatch has [`ApproximateAgeOfOldestMessage`](https://docs.aws.amazon.com/AWSSimpleQueueService/latest/SQSDeveloperGuide/sqs-available-cloudwatch-metrics.html) |
| RabbitMQ | The queue's length, ["the number of messages ready for delivery"](https://www.rabbitmq.com/docs/queues), comes with the answer to `queue.declare`. A message that waits for its time is not among them, as the contract's check shows on 4.4.1. It is 0, too, when the queue's leader does not answer the broker within 250 ms, as while most of a cluster's nodes are down ([4.4.1's source](https://github.com/rabbitmq/rabbitmq-server/blob/v4.4.1/deps/rabbit/src/rabbit_quorum_queue.erl#L1411-L1427)) | It does not say |

Most emails that wait have no job that is due. A process sends a few at once, 2 by default, and puts the job of any other off for a moment ([ADR 0103](0103-send-email-through-jobs.md)). Tried here with a mail server that takes a second for each: 22 seconds after 2,000 emails were queued, one worker had 1,959 still to send, and the queue had 45 jobs due, the first of them for half a second. #61 had expected the jobs' backlog to cover email.

Alternatives for what measures them:

1. **The exporter of the database or the broker, or CloudWatch.** Each is one more thing to run and to let in, under names of its own for each queue, and one for Postgres has to be told what a due job is.
2. **A counter that goes up when a job is queued and down when it ends.** It drifts whenever a process stops in between, and begins at zero again with each one that starts.
3. **A gauge that the workers read as their metrics go out.** It is missing just when no worker runs.
4. **The same gauge, read by every process that runs or queues jobs.**

## Decision

- **Every `bento serve` and `bento work` reports five gauges** (`server/src/backlogs.rs`), which it reads as its metrics go out, and only then: once a minute by default, and never where no metrics are exported.
  - `jobs.due.count`: how many jobs are due and wait for a worker. One that waits for its time, such as one to be tried again later, does not count, nor does one that a worker runs.
  - `jobs.due.longest_wait`, in seconds: how long the job that is due the longest has waited, and 0 when none waits. SQS and RabbitMQ do not say, so with them it is not exported.
  - `jobs.dead.count`: how many dead jobs are kept.
  - `notifications.pending.count`: how many emails in the outbox are neither sent nor given up on, whatever each waits for: a worker, its turn, its next try, or a provider that refuses the sender.
  - `notifications.pending.longest_wait`, in seconds: for how long the one of them that was queued first has waited, and 0 when none waits. The outbox is in Postgres whatever the queue is, so it always says.
- **Each says the number of the whole queue, or outbox, whichever process exports it.** So the greatest of them is the answer, and their sum means nothing.
- **They have no attributes.** Postgres could count the jobs of each kind, but neither broker can, and a gauge is to mean the same whatever the queue.
- **One reading serves the gauges of an export**, and each store has 6 seconds to answer. OpenTelemetry's reader asks for each gauge on a thread of its own, with no limit of time, and exports nothing until each has answered. So the reading runs on the server's own runtime, and that thread waits for it for 7 seconds at most.
- **What fails, or takes longer, is left out of that export**, rather than said again from before, and a `WARN` says why: `counting the jobs that wait failed`, `counting the dead jobs failed` or `counting the emails that wait failed`. A runtime that is too busy to read anything logs `counting what waits failed: …`, on the process's own output alone, since nothing that the reader's thread logs is exported. Every other metric goes out all the same.
- **RabbitMQ's 0 is exported as it comes**, though it can mean that the broker does not know: its answer is the same in both cases. The workers tell them apart, since each of their claims fails meanwhile, and logs `claiming jobs failed`.
- **Postgres stops counting at 100,000**, so a gauge at that number means "at least", and with more emails than that, the longest wait is among those due the longest. Every process counts at each export, and most of all when much waits. Here, on Postgres 16.16, 1,000,000 due jobs took 80 to 340 ms to count, and the first 100,000 of them 10 to 25 ms; the first 100,000 emails, with bodies of 1,500 characters, took 60 to 100 ms. All of these were in memory. It ends a count by itself after 2 seconds, as when a migration holds the table: given up on by the server alone, it would keep its connection for as long as the lock lasts.
- **The counts are part of the ports**, `JobQueue::backlog`, `DeadJobRepository::count` and `NotificationRepository::backlog`, so each adapter answers for its own store, and the contracts' checks run against every one. The use cases that ask for them take no caller, since only the server calls them ([ADR 0033](0033-who-authorizes.md)).

#61 proposed the counts and that gauges read them. Their names, that every process reads them, the limits and what is left out are decided here.

## Consequences

- A backlog shows whether or not a worker runs. Once one does, only the outbox's gauges show a backlog of emails.
- **With SQS, the role of every `serve` and `work` needs `sqs:GetQueueAttributes`** on the queue. Without it, `jobs.due.count` is missing and each export logs the `WARN`; the jobs run as before.
- SQS delays a message for 15 minutes at most, so a job due later than that comes up every 15 minutes, for a worker to send on ([ADR 0020](0020-jobs-on-sqs.md)). It counts until one does: for a moment, or for as long as none runs.
- With SQS or RabbitMQ, nothing here says for how long jobs have waited, which #61 asked of every queue. There, the sign that the workers do not keep up is a count that does not come down again, or with SQS CloudWatch's metric.
- Each process adds three short reads of the database a minute, or two and a question to the broker: with SQS, some 43,000 requests a month for each. RabbitMQ is asked over the connection that takes jobs, which it still answers while it is short of memory or disk. So an instance that runs no worker now holds two connections to it, as the others do, and each count has a channel of its own on that one.
- The first counts after Postgres starts read what they count from the disk, and can run out of their 2 seconds: with 300,000 emails that waited, in no order, the first count did, and with 600,000, the first two. The gauges are then missing from as many exports. 600,000 due jobs in a table that was never vacuumed took 3.5 seconds.
- While a store does not answer, each export of that process's metrics goes out up to 7 seconds late. Requests and jobs do not wait for it.
- The last export of a process that stops leaves the gauges out: its runtime has ended by then.
- A project with an adapter of its own for `JobQueue`, `DeadJobRepository` or `NotificationRepository` writes the new function.
