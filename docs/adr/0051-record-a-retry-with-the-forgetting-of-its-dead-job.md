# 0051. Record a dead job's retry with the forgetting of the dead job, once the job is queued again

- Status: accepted
- Date: 2026-12-08
- Amends [0049](0049-record-every-admin-action.md)

## Context

[ADR 0049](0049-record-every-admin-action.md) records each admin action in the write's own transaction, in the module's `changes` table. Deleting a dead job (`jobs:DeleteDeadJob`) is one write: the dead job is forgotten, and its record shares that transaction.

Retrying one (`jobs:RetryDeadJob`) is two writes: the job is queued again, and the dead job is forgotten. `JOBS_QUEUE` may put the queue in another service, SQS or RabbitMQ, so the two share no transaction. The job is queued first, so that it is never lost: if forgetting fails, it is shown as dead while it runs.

The alternatives:

- **Save the record before the job is queued.** A record would then say that a job was retried when queuing it failed.
- **Queue the job through an outbox in the jobs schema**, in the forgetting's transaction, and relay it to the queue. Both writes would share one transaction, but every queue would need a relay, for one admin action.

## Decision

- **The record is saved with the forgetting, in its transaction** (`DeadJobRepository::forget_retried`), once the job is queued again.
- **It is saved even when the job has died again meanwhile.** Only this death is forgotten: a worker may already have run the job again and kept it as dead again, which stays. The job was queued again either way.
- **A record is never saved for a retry that did not happen.** If queuing fails, nothing is forgotten and nothing is recorded.

## Consequences

- If forgetting fails once the job is queued again, the request fails, and the job runs without a record of the retry. The one list misses that retry, as it misses what an instance of an earlier release does (ADR 0049).
- A retry's record says that the job was queued again, not that it ran or how it ended.
