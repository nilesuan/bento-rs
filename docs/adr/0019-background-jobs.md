# 0019. Run background jobs from a queue behind a port, with retries and dead jobs

- Status: accepted; what the queue promises is narrowed by [0020](0020-jobs-on-sqs.md)
- Date: 2026-12-05
- Amended by [0039](0039-delete-rows-past-their-retention-period.md): a dead job that no admin retried or deleted is deleted once its retention period has passed (`JOBS_DEAD_RETENTION_DAYS`)
- Amended by [0040](0040-leave-a-newer-releases-jobs-and-built-ins.md): a worker passes over a job of a kind it does not know, without counting a try, and keeps it as a dead job once workers have passed it over for a day
- Amended by [0071](0071-ask-about-each-item-a-list-returns.md): every page of dead jobs is asked about again with each kind it holds, for `jobs:GetDeadJob` as well as `jobs:ListDeadJobs`, whether or not `?kind=` names one
- Amended by [0086](0086-let-a-job-be-unique-by-a-key.md): a job may be unique by a key among the jobs of its kind, kept as a hash in the jobs database whatever the queue, until the job ends or an hour past its due time
- Amended by [0103](0103-send-email-through-jobs.md): a handler may put its job off until a time it names, with no try counted, and the notifications module sends its email through jobs
- Amended by [0112](0112-measure-the-backlogs-of-jobs-and-of-email.md): the queue says how many jobs are due, and the store of dead jobs how many it keeps, for gauges that every process exports
- Amended by [0124](0124-keep-a-jobs-trace-without-its-callers-baggage.md): a job keeps the `traceparent` and `tracestate` of the request that queued it, whatever `OTEL_PROPAGATORS` says, and never its `baggage`
- Amended by [0170](0170-turn-apis-and-modules-on-with-switches.md): while the files module is off, `files:DeleteContent` fails where the store holds no content of the files that are left
- Amended by [0220](0220-keep-each-tenants-rows-apart.md): a job holds the tenant that it was queued for, and runs for it
- Amended by [0225](0225-run-jobs-on-a-schedule.md): a module can have a kind of job run on a schedule, one at a time, and of the dead jobs that the schedule queued itself only the newest is kept. A try can change what its job carries into the next one

## Context

Modules had no way to defer work, or to retry it when what it calls fails. The notifications module has its own outbox and worker ([ADR 0010](0010-notifications-module.md)), but nothing else could use them. The files module deleted a file's content inline, right after its record: when the blob store did not answer, the content was logged and left behind for good.

The request was for retries and backoff, for a way to queue work and keep the jobs that fail (a dead-letter queue), and for a module of its own, with SQS, RabbitMQ or another queue as adapters.

What a job system has to settle:

- **Delivery.** A worker can stop halfway through a job, between doing the work and recording that it did. The job then runs again, or is lost. No queue avoids both without the work and the queue sharing a transaction, and modules keep their data apart ([ADR 0005](0005-postgres-schema-per-module.md)).
- **Failures.** Some failures pass, such as an outage or a timeout. Others never will, such as a payload that cannot be read or a record that is gone. Retrying the second kind only delays the alert.
- **Bursts.** After an outage, every job that failed during it is due again. If all of them retry at the same moment, the service that just came back is flooded.
- **Where the queue lives.** Postgres is already there. SQS and RabbitMQ scale further, and some teams run them already.

Alternatives:

- **`tokio::spawn` from use cases.** Nothing survives a restart, nothing retries, and nothing is left to see when it fails.
- **A job crate, such as apalis.** It would bring its own storage, its own worker model and its own idea of a job's state, in every layer it touches. The kernel port would wrap it anyway, so that use cases stay free of it (rule 2).
- **Only an external broker.** Every project, and every developer's machine, would need SQS or RabbitMQ to run the template, and the tests would need one too.
- **An outbox per module**, as notifications has. Every module would repeat the table, the claim and the worker.
- **Exactly once, with a dedupe key per job.** A unique key in Postgres would refuse a second job with the same key. But SQS standard queues have no deduplication, and FIFO queues only within a 5-minute window. RabbitMQ has none built in. The port would promise what most adapters cannot keep, and every adapter must behave the same (rule 12). Handlers have to cope with a job that runs twice anyway, so the port promises only that.
- **A trace that spans every try.** If each try were a child of the request that queued it, that request's trace would last as long as the job's retries, for hours.

## Decision

- **A port in the kernel.** Modules queue jobs through `kernel::Jobs` and run them with `kernel::JobHandler`. A module declares each `JobKind` in `domain/src/jobs.rs`, named `<module>:<Job>` like an action, with its number of tries (10 by default) and the timeout of a try (60 seconds by default). Its handlers live in its application layer, and its `<Module>UseCases::job_handlers()` lists them. `server` collects the kinds (`job_catalog()`) and the handlers, and refuses to start unless each kind has exactly one handler. A job of a kind that no module declares is refused when it is queued.
- **A jobs module** implements the port and keeps the jobs. Its `JobQueue` port holds the jobs that are waiting. Its `DeadJobRepository` port holds the jobs that died. Both have a Postgres and an in-memory adapter, and both pass one contract (`modules/jobs/infrastructure/tests/contract.rs`).
- **Postgres is the default queue.** A worker claims due jobs with `FOR UPDATE SKIP LOCKED`, so any number of workers, on any number of instances, take different jobs. Claiming a job counts as a try and moves its due time to the end of a lease: the longest timeout of any kind, plus a minute. The job of a worker that stops is due again when its lease runs out. A try ends only with the claim that started it, so a worker whose lease ran out cannot finish a job that another worker holds.
- **At least once.** A job can run twice, so handlers must be idempotent. A job's id stays the same on every try, and when an admin retries it, so a handler can pass it on as an idempotency key. A job is queued after the change it follows is saved: if queuing fails, the change stands, and the use case returns the error, or logs it when the job was only a clean-up.
- **The error decides.** A handler's `Internal` error (an outage, a timeout, a panic) is tried again. Any other kind of error, such as `NotFound` or `Validation`, means the job can never succeed, and it dies at once.
- **The waits grow, with jitter.** After the first failed try, a job waits 15 seconds. Each later failure doubles the wait, up to an hour. Each wait is then cut by up to half, by an amount taken from a hash of the job's id and the try's number. Jobs that failed together are spread out ("equal jitter"), and a job's waits are the same from one run to the next, which keeps tests deterministic.
- **Dead jobs are kept for admins.** A job that dies, of a lasting error or on its last try, moves to `jobs.dead_jobs`, with its payload, its tries and its last error and causes. Admins list them (newest first, all or of one kind), read them, retry them with all their tries ahead of them, or delete them, over REST (`/api/v1/jobs/dead`) and GraphQL. Payloads can name people, so `JobsReadOnlyAccess` and `JobsFullAccess` are attached to no role by default, and the `jobs:Kind` condition key lets a policy cover one module's jobs. A page of every kind is authorized again with each kind it holds, so a policy that denies one kind denies that page. A retry checks that a module still declares the job's kind (`jobs.kind_not_declared`, 409, if not), and forgets only the death it retried: if the job died again meanwhile, the new dead job stays. A try whose lease ran out, while another claim holds the job, keeps no dead job: `bury` writes it before the job leaves the queue, and forgets it again when `JobQueue::complete` says the claim no longer held.
- **One worker per instance.** `bento serve` runs it beside the API. `bento work` runs it alone, with the notification worker, so that the two can be scaled apart (`APP_RUN_WORKERS=false` on the API). `JOBS_CONCURRENCY` (8) jobs run at once. Each try runs in a task of its own, so a panic fails the try, not the worker, and the try stops when its kind's timeout runs out. On shutdown, the worker claims nothing more, and waits for the tries in hand.
- **Each try is a trace of its own**, a consumer span named `job <kind>`, linked to the trace that queued the job. `TracedJobs`, the `kernel::Jobs` that `server` gives the modules, writes that trace down with the job, through `platform::telemetry::trace_headers`, and `link_trace` links the try to it. Each try's duration goes into `jobs.try.duration`, by `job.kind` and `outcome` (`done`, `retried` or `dead`), and an error that kills a job reaches Sentry as `job <kind>`.
- **The first job** removes a deleted file's content (`files:DeleteContent`), which is now retried until the blob store takes it. A worker must reach the same blob store as the API that queued the job: the payload names the content, not the store, and content that is already gone counts as removed.

## Consequences

- Work that can wait, or that must outlast an outage, is a declared kind of job, a payload and a handler, and every module gets the same retries, dead jobs, traces and metrics.
- A queue on SQS or RabbitMQ is one adapter of `JobQueue` that passes its contract. Dead jobs stay in Postgres whatever the queue, so admins keep the same API.
- Handlers must be idempotent. A job that runs twice must leave things as one run would.
- A job queued just before its module's change fails to save, or a change saved just before queuing fails, leaves the two out of step: modules have no transaction in common. Use cases queue after the change, so the worst case is a clean-up that never runs. It is logged.
- An idle worker queries the queue once a second, on an index of due jobs.
- Dead jobs are kept until an admin deletes them.
- The notifications module keeps its own outbox. Moving its deliveries onto jobs would be a decision of its own.
