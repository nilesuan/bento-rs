# 0086. Let a job be unique by a key, kept as a hash in the jobs database whatever the queue

- Status: accepted
- Date: 2026-12-22
- Amends [0019](0019-background-jobs.md) and [0020](0020-jobs-on-sqs.md)

## Context

A sweep, a resync with a third party or a report rebuild should not pile up when a button is pressed twice, or when a schedule fires while the last run is still going (#245). Each module had to write its own guard. [ADR 0019](0019-background-jobs.md) set aside a dedupe key on every job, since SQS and RabbitMQ deduplicate nothing and the port would have promised what most queues cannot keep, and [ADR 0020](0020-jobs-on-sqs.md) told code not to count on Postgres keeping one job per id.

What a fix has to settle:

- **Where the key lives.** A broker cannot look up a message by a key, and every queue must behave the same ([rule 12](../../AGENTS.md#rules)).
- **Instances at once.** Two instances that queue the same work at the same moment must not both queue it.
- **What the second dispatch is told.** It gets the first job's id, and takes it that the work is queued. While the first is still being queued, which may fail, that is not so yet.
- **Release.** A key is released when its job ends. Something may never release it: a broker that loses the job's message, an instance that stops between two steps, or a dispatch cut short between taking the key and queuing the job. That last needs no crash: the server drops a request whose client goes away, and stops one that runs past `APP_REQUEST_TIMEOUT_SECS`, which a push to RabbitMQ can reach, since a broker short of memory or disk blocks every connection that publishes ([ADR 0021](0021-jobs-on-rabbitmq.md)).
- **Personal data.** A module may build a key from an email or another personal value.
- **The port.** Modules that do not opt in must change nothing.

Alternatives:

- **The broker's own deduplication.** SQS FIFO queues deduplicate for 5 minutes, and cannot delay one message ([ADR 0020](0020-jobs-on-sqs.md)). RabbitMQ has none.
- **A unique index on `jobs.jobs`.** The key would live exactly as long as the job's row, with nothing to expire, but only on Postgres: deployments on SQS and RabbitMQ would get nothing.
- **Keys inside each queue adapter.** Postgres could take the key in the job's own transaction. The SQS and RabbitMQ adapters would each need a store in Postgres and the same steps around it: the same logic three times, in adapters.
- **One key per kind**, as `#[job(unique)]` does in Laravel Rust. A key per value covers it: a module that wants one job of a kind at a time gives every job the same key.
- **A lock in Redis, with a time to live.** The jobs module keeps nothing in Redis, and its database is there whatever the queue.
- **The id of a job still being queued, at once.** If queuing it then failed, the second caller would count on work that nothing does. An error at once would fail one of two dispatches made together, as when a button is pressed twice.
- **No expiry.** A key that nothing released would hold back its dispatches for good.
- **An expiry for each kind**, as Sidekiq's `unique_for`. One bound serves until a kind needs another.
- **The key in clear**, or a keyed hash. In clear, a key built from an email would put the email in a table. A keyed hash would need a secret that the jobs module does not have, and the job's payload holds the same ids anyway.

## Decision

- **A module opts in per job:** `NewJob::new(KIND, &payload)?.unique_by(key)`. While a job of that kind with that key waits or runs, `Jobs::enqueue` queues nothing and returns the id of that job. A job without a key is queued as before. Keys are scoped by kind: two kinds may use the same key. `NewJob`'s `Debug` hides the key.
- **Only a hash is kept:** the SHA-256 of the key (`jobs_domain::UniqueKey`), whose `Debug` hides it too. Keys are never logged.
- **Keys live in the jobs database, whatever the queue**, behind a port, `UniqueKeys` (`PgUniqueKeys` on `jobs.unique_keys`, and `InMemoryUniqueKeys`), as dead jobs do. The job carries its key's hash with it (`QueuedJob::unique_key`): in a new nullable column, `jobs.jobs.unique_key`, on Postgres, and in an optional `uniqueKey` field of a broker message's body, so that each claim gives it back. A release that does not know the field ignores it.
- **Taking a key is one statement:** an `INSERT … ON CONFLICT (kind, key_hash) DO UPDATE` that keeps the holder unless its key has expired, and returns the holder and whether its job is queued. Two instances never both take a key. The memory adapter does the same under its lock.
- **A dispatch gets another job's id only once that job is queued.** The key says whether it is (`jobs.unique_keys.queued`): no while the dispatch that took the key queues the job, yes once that dispatch, or a worker's claim, has kept the key. A dispatch that finds the key held by a job still being queued asks again, after 20 ms and then less and less often. It gets that job's id once it is queued, or takes the key for its own job once queuing the other failed. After 5 seconds it fails.
- **The use cases take, keep and release keys.** `EnqueueJob` takes the key for a minute (`jobs_domain::QUEUING_HOLD`), queues the job, then keeps the key for as long as the job needs it, as below; if queuing fails, it releases the key again. `ClaimJobs` keeps the key of each job it claims, and releases it when it keeps the job as a dead job. `FinishJob` releases it once the job succeeds, fails for good or dies, and keeps it when the job is given back to be tried again. Each of these acts only while the job holds its key, and a release only once the queue says that the claim still held the job.
- **Queuing a unique job goes on when its caller goes.** `server`'s `TracedJobs`, which modules queue through, runs it in a task of its own and waits for that. A request that is dropped or stopped then cuts nothing short, which would leave a key that no job releases, or a job whose key soon expires. The task has a minute, so it ends before the key it took expires. A job without a key leaves nothing behind, and is queued as before.
- **A key is taken for a minute, not for its job's whole time.** An instance that stops still cuts a dispatch short, and may leave a key that no job will release. Taken for the whole time, that key would drop every later dispatch until an hour after the job was due, days away for a job queued for later, while no queue held a job.
- **A claim keeps the keys of all its jobs with one statement**, before any of them runs, and once that fails, the claims that follow in the same round of the worker keep none. A statement on the keys fails after 5 seconds, the wait for a connection included, so that a database that falls silent, as in a failover, does not stop a worker on SQS or RabbitMQ for good. Those seconds pass while the claim's leases run and its worker's loop stands still: one statement for each job, with the jobs database slow or down, could outlast the minute that a lease leaves for this, and the minute after which `bento work` fails its liveness probe. The keys left so expire when they would have, an hour after their jobs were due.
- **A key expires an hour after its job is next due** (`jobs_domain::KEY_HOLD`, `key_expiry`): after the time it was queued for, the end of a claim's lease, or the time a failed try gives it back for. Each pushes the expiry later, never earlier. A dispatch treats an expired key as free, and takes it over. The hour bounds both ways a key can go wrong: a key that nothing releases holds back its dispatches for at most an hour after its job was last due or leased; and a job that waits more than an hour past its time for a worker loses its key, so that a dispatch can then queue a second one.
- **An admin's retry of a dead job runs without its key.** The key was released when the job died, and the retry is queued whatever job holds it since.
- **The contract** checks the port of keys against memory and Postgres (`keys::…`), the wait for a job still being queued included; that each queue gives a job's key back with each claim, after a retry and a pass-over too (`queue::…`); and runs the use cases over each queue, memory, Postgres, SQS and RabbitMQ, with a store of keys (`unique::…`): a second dispatch while the first job waits, runs or waits to be tried again queues nothing and returns the first job's id; the key is free again once the job succeeds, fails for good or dies; a key is held until it expires, then free; and dispatches made at once queue one job. `jobs-infrastructure`'s tests use `jobs-application` for that, which the dependency rule allows a test of the same module.

## Consequences

- A module gets one job at a time for each key by adding `.unique_by(key)`. Nothing changes for those that do not.
- **A dispatch while the job runs is dropped.** A job that must see every change made while it runs either is not unique, or checks again before it ends.
- **Costs.** Queuing a unique job is two more writes in the jobs database, one to take its key and one to keep it; a duplicate is one, whose row is locked and written back as it was, and one more each time that it asks again while the first is being queued. A claim is one write more when it takes unique jobs, however many, and ending each of them is another. Jobs unique by nothing cost nothing more. On SQS and RabbitMQ, a unique job now reaches Postgres too.
- **The key and the queue share no transaction**, so that one can be left without the other:
  - An instance that stops before it has queued a job leaves the key held for a minute, during which dispatches with the key fail. One that stops between ending a job and releasing its key leaves it held until an hour after the end of the job's last lease, and a broker that loses a job's message, until an hour after the job's time, however far ahead that was. Until then, dispatches with the key return the id of a job that no queue holds, and queue nothing.
  - A job can be queued with no key held for it: when its instance stopped, or the jobs database failed, after it queued the job but before it kept the key, which then expires in a minute unless a worker claims the job first; or when queuing it failed or ran out of its minute, as its dispatch saw it, though the queue took the job. A later dispatch can then queue a second one beside it. An extra run is the lesser harm: a job may run twice anyway ([ADR 0019](0019-background-jobs.md)), while a dropped dispatch is work that nothing does.
- **On SQS, a late worker releases the key.** SQS cannot tell a lease that ran out from one that holds, and now and then hands a message out twice at once ([ADR 0020](0020-jobs-on-sqs.md)), so `SqsJobQueue::complete` says that every claim still held the job. A worker whose try ends the job after its lease ran out, or the first of two that run the job at once, releases the key while the other may still run it, and a dispatch can then queue a second job beside it.
- **A rollout from a release without this change.** An older worker runs a unique job without keeping or releasing its key, and on SQS or RabbitMQ a job that it gives back loses its key. The key then holds until an hour after the job was due. Take this release everywhere before a module dispatches unique jobs.
- **Keys that nothing released stay in `jobs.unique_keys`** — a kind, a hash, a job's id, whether it was queued, and a time — until a dispatch of that kind with that key takes them over. A sweep of expired keys is left for later.
- **A dead job retried by an admin** may run beside a job queued since with its key.
- **One migration** adds a nullable column and a table, with a lock timeout. The running release keeps working, since it names the columns it reads and writes.
