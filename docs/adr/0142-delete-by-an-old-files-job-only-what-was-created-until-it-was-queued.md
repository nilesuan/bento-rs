# 0142. Delete by an old files job only what was created until it was queued

- Status: accepted
- Date: 2026-12-26
- Amends [0094](0094-let-only-the-latest-last-pass-erase-and-make-no-account-under-an-id-being-erased.md)

## Context

An erasure deletes 100 of a deleted user's files at a time, and leaves the rest to a job. Since [ADR 0094](0094-let-only-the-latest-last-pass-erase-and-make-no-account-under-an-id-being-erased.md), in 0.3.0, that job is a `files:EraseOwnerFilesUntil`, which carries the time until which it deletes. The ones that an earlier release queued, `files:EraseOwnerFiles`, carry the owner's id alone, and that decision left them as they were: each deletes every file of the owner, whenever it runs, and queues the next as the same kind.

Behind an identity provider, whoever comes back after their account was deleted gets the same id. So a `files:EraseOwnerFiles` job that ran late, after tries that failed, as a copy that a queue handed out again, or because an admin retried it from the dead jobs, deleted the files of their new account too. [RB-05](../product/runbook.md#rb-05-handle-dead-jobs) had an admin compare two times in the database before a retry, and nothing did so for a worker. Aikido's scan of the code found it, on 2026-12-25.

Alternatives:

- **Stop running these jobs.** Each is all that is left to delete those files, so what a deleted user had left would stay.
- **Ask the users module when the account that has the id was made.** It takes a port and a bridge between two modules, for a kind of job that nothing queues any more.

## Decision

A `files:EraseOwnerFiles` job deletes the files created until it was queued, `Job::enqueued_at`. A job keeps that time through every try, on every queue, and when an admin retries it. It leaves the rest to a `files:EraseOwnerFilesUntil` job with that time, so nothing queues the old kind any more: 0.3.0's workers know the new one, and those of the releases before pass it over ([ADR 0040](0040-leave-a-newer-releases-jobs-and-built-ins.md)).

The code is `EraseOwnerFiles::handle`, in [erase_owner.rs](../../modules/files/application/src/erase_owner.rs).

## Consequences

- An account made again after the job was queued keeps its files, however late the job runs.
- The deleted account's files still go: whatever it had was created before the job was queued, but for what a request that was still running wrote, which the erasure's last pass deletes, as ever.
- **A worker without this change,** one of 0.3.0 included, still runs such a job without the limit, and queues the next as the same kind. If the user had enrolled again by then, the next one's time is later than their new account, and a worker with this change deletes what that account had stored until then, even once no worker without it runs. So the new account's files are safe where both hold: every worker has this change, and the job was queued before the user enrolled again. RB-05 has an admin wait for the first and check the second before a retry. Nothing checks the second for a job that the queue hands out.
- **After a rollback to 0.1.0 or 0.2.0,** the rest of such a job is of a kind that those releases do not know, as is each `files:EraseOwnerFilesUntil` job that 0.3.0 queued: their workers pass it over for a day, it dies, and their sweep deletes it `JOBS_DEAD_RETENTION_DAYS` later. Retry it before that, once 0.3.0 or a later release runs again, as [ADR 0094](0094-let-only-the-latest-last-pass-erase-and-make-no-account-under-an-id-being-erased.md#consequences) says.
- Unchanged: a pass of the erasure, `users:EraseUserData`, that a release before 0.3.0 queued still erases by the id, whatever account has it then, as ADR 0094 says. RB-05 says what to check first.
- The kind stays declared, so that the ones that wait, as dead jobs above all, which are never swept, can still run.
