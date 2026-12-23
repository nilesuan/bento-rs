# 0112. Measure the jobs that wait and the dead ones, from every process that runs or queues jobs

- Status: accepted
- Date: 2026-12-23
- Amends [0017](0017-observability.md) and [0019](0019-background-jobs.md)

## Context

Nothing measured how many jobs waited. `jobs.try.duration` counts the tries that have run, so when no worker runs, or too few do, it says less, not more, while emails, erasures and the removal of files wait. Dead jobs wait for an admin, and nothing said how many there were unless someone listed them.

Jobs wait in Postgres, SQS or RabbitMQ, and each can say something else of what it holds. As their documentation had it on 2026-12-23:

| Queue | How many jobs are due | For how long the first has waited |
|---|---|---|
| Postgres | A count of the rows that are due, which an index holds | The row that is due the longest says when it fell due |
| SQS | [`ApproximateNumberOfMessages`](https://docs.aws.amazon.com/AWSSimpleQueueService/latest/APIReference/API_GetQueueAttributes.html), the messages "available for retrieval", counts neither those that are delayed nor those that a worker holds. It is approximate, and may be a minute or more behind | Its API does not say. CloudWatch has [`ApproximateAgeOfOldestMessage`](https://docs.aws.amazon.com/AWSSimpleQueueService/latest/SQSDeveloperGuide/sqs-available-cloudwatch-metrics.html) |
| RabbitMQ | The queue's length, ["the number of messages ready for delivery"](https://www.rabbitmq.com/docs/queues), comes with the answer to `queue.declare`. A message that waits for its time is not among them, as the contract's check shows on 4.4.1 | It does not say |

Alternatives for what measures them:

1. **The exporter of the database or the broker, or CloudWatch.** Each is one more thing to run and to let in, under names of its own for each queue, and one for Postgres has to be told what a due job is.
2. **A counter that goes up when a job is queued and down when it ends.** It drifts whenever a process stops in between, and begins at zero again with each one that starts.
3. **A gauge that the workers read as their metrics go out.** It is missing just when no worker runs.
4. **The same gauge, read by every process that runs or queues jobs.**

## Decision

- **Every `bento serve` and `bento work` reports three gauges** (`server/src/job_gauges.rs`), which it reads as its metrics go out, and only then: once a minute by default, and never where no metrics are exported.
  - `jobs.due.count`: how many jobs are due and wait for a worker. One that waits for its time, such as one to be tried again later, does not count, nor does one that a worker runs.
  - `jobs.due.longest_wait`, in seconds: how long the job that is due the longest has waited, and 0 when none waits. SQS and RabbitMQ do not say, so with them it is not exported.
  - `jobs.dead.count`: how many dead jobs are kept.
- **Each says the number of the whole queue, whichever process exports it.** So the greatest of them is the answer, and their sum means nothing.
- **They have no attributes.** Postgres could count the jobs of each kind, but neither broker can, and a gauge is to mean the same whatever the queue.
- **One reading serves the three gauges of an export**, and has 6 seconds to come. OpenTelemetry's reader asks for each gauge on a thread of its own, with no limit of time, and exports nothing until each has answered. So the reading runs on the server's own runtime, and that thread waits for it for 7 seconds at most.
- **What fails, or takes longer, is left out of that export**, rather than said again from before, and a `WARN` says why: `counting the jobs that wait failed`, or `counting the dead jobs failed`. The rest goes out all the same.
- **Postgres stops counting at 100,000**, so a gauge at that number means "at least". Every process counts at each export, and most of all when much waits: here, on Postgres 16.16, 1,000,000 due jobs took 80 to 340 ms to count, and the first 100,000 of them 10 to 25 ms. It ends a count by itself after 2 seconds, as when a migration holds the table: given up on by the server alone, it would keep its connection for as long as the lock lasts.
- **The counts are part of the ports**, `JobQueue::backlog` and `DeadJobRepository::count`, so each adapter answers for its own store, and the contract's checks run against every one. The two use cases that ask for them take no caller, since only the server calls them ([ADR 0033](0033-who-authorizes.md)).

#61 proposed the counts and that gauges read them. Their names, that every process reads them, the limits and what is left out are decided here.

## Consequences

- A backlog shows whether or not a worker runs, and emails are part of it, since a job sends each ([ADR 0103](0103-send-email-through-jobs.md)). An email that waits because the provider refuses the sender is put off, so it is not due, and does not count: the log says that the sender is refused.
- **With SQS, the role of every `serve` and `work` needs `sqs:GetQueueAttributes`** on the queue. Without it, `jobs.due.count` is missing and each export logs the `WARN`; the jobs run as before.
- With SQS or RabbitMQ, nothing here says for how long jobs have waited, which #61 asked of every queue. There, the sign that the workers do not keep up is a count that stays above zero, or with SQS CloudWatch's metric.
- Each process adds two short reads of the database a minute, or one and a question to the broker: with SQS, some 43,000 requests a month for each. RabbitMQ is asked over the connection that takes jobs, which it still answers while it is short of memory or disk. So an instance that runs no worker now holds two connections to it, as the others do.
- While the queue or the database does not answer, each export of that process's metrics goes out up to 7 seconds late. Requests and jobs do not wait for it.
- The last export of a process that stops leaves the three out: its runtime has ended by then.
- A project with an adapter of its own for `JobQueue` or `DeadJobRepository` writes the new function.
