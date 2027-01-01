# 0039. Delete what the modules keep once its retention period has passed

- Status: accepted
- Date: 2026-12-06
- Amends [0008](0008-identity-module.md), [0010](0010-notifications-module.md), [0019](0019-background-jobs.md) and [0025](0025-service-accounts.md)
- Amended by [0042](0042-erase-a-user-in-every-module.md): the sweep passes over a dead `users:EraseUserData` or `files:EraseOwnerFiles` job, which is all that is left to finish an erasure: it waits for an admin however long that takes
- Amended by [0094](0094-let-only-the-latest-last-pass-erase-and-make-no-account-under-an-id-being-erased.md): the sweep deletes the users module's records of erasures that ended long enough ago that their ids are no longer refused, and passes over a dead `files:EraseOwnerFilesUntil` job too
- Amended by [0103](0103-send-email-through-jobs.md): beside its hourly sweep, the sweeper has a job queued, every minute, for each email that is overdue
- Amended by [0164](0164-sweep-the-contents-that-no-file-record-names.md): the content that a dead `files:DeleteContent` job leaves in the store no longer stays for good once its job is deleted: the daily sweep of the contents that no record names removes it, once an admin turns it on. The sweeper also queues that sweep's daily pass
- Amended by [0165](0165-let-people-connect-apps-on-a-page-of-this-server.md): what is known of a connected app is deleted once the last of its tokens expired `AUTH_TOKEN_RETENTION_DAYS` ago
- Amended by [0228](0228-remember-each-delivery-of-a-webhook.md): the hourly sweep deletes the unique keys that expired more than a day ago, those of webhooks' deliveries among them
- Amended by [0231](0231-keep-the-list-of-revoked-tokens-in-postgres-without-a-cache-server.md) and [0232](0232-count-attempts-in-postgres-and-in-each-process-without-a-cache-server.md): without a cache server, the hourly sweep also deletes the entries of the list of revoked tokens whose tokens have all expired, and the counts of attempts whose window has ended

## Context

Rows that no request needs any more were kept for good ([KI-05](../product/known-issues.md)):

- **identity:** refresh tokens once used or expired, email links' tokens once used or expired ([ADR 0008](0008-identity-module.md): "Expired refresh and one-time tokens accumulate until a cleanup job is added"), and client secrets once expired or revoked, for as long as their service account lasts ([ADR 0025](0025-service-accounts.md)).
- **notifications:** emails sent or given up on, with their recipient, subject, attempts and last error ([ADR 0010](0010-notifications-module.md): "kept until a retention job is added"). Since #32 their body is emptied.
- **jobs:** dead jobs, whose payloads can name people, until an admin retries or deletes them ([ADR 0019](0019-background-jobs.md)).

They hold email addresses and user ids, and the tables grow with use, without a limit. Each kind of row needs a retention period, and something that applies it. Finished jobs needed nothing: Postgres deletes a job's row when its try completes, SQS deletes the message and RabbitMQ acknowledges it.

Several instances run the same binary, each with its workers. Only a module touches its own tables, and a module may have a database of its own ([rule 4](../../AGENTS.md#rules)).

## Decision

- **Each module deletes its own rows**, through a use case that only the system runs, so it takes no actor ([ADR 0033](0033-who-authorizes.md)):
  - identity's `DeleteExpiredTokens`: refresh tokens and email links' tokens that expired, used or not, and client secrets that stopped working, because they expired or were revoked, more than `AUTH_TOKEN_RETENTION_DAYS` ago (30 by default). Behind an identity provider there is none.
  - notifications' `DeleteOldNotifications`: emails sent or given up on more than `MAIL_RETENTION_DAYS` ago (30). A pending email is never deleted, however old.
  - jobs' `DeleteOldDeadJobs`: dead jobs that died more than `JOBS_DEAD_RETENTION_DAYS` ago (90), unless an admin retried or deleted them first. A job that died again since a retry counts from its latest death.
- **A port method deletes a batch.** `delete_expired`, `delete_stopped`, `delete_settled` and `delete_died_before` take a time and a limit, delete up to the limit of rows that stopped before that time, those that stopped first first, and return how many they deleted. The Postgres adapters pick the rows `FOR UPDATE SKIP LOCKED`, in a common table expression, then delete them. A statement holds at most 1000 row locks, for a moment. Instances that sweep at once delete different rows, and none waits for another. Each method is checked in its port's contract, against memory and Postgres.
- **When a row stopped being needed is a time it already has:** a token's `expires_at`; the earlier of a secret's `expires_at` and `revoked_at`; a dead job's `died_at`; and a settled email's `next_attempt_at`, which is the end of the lease under which its outcome was saved, since an outcome is saved only while its lease holds. No column was added.
- **Indexes find the rows** without reading the whole table: `identity.refresh_tokens (expires_at)`, `identity.one_time_tokens (expires_at)` and `notifications.notifications (next_attempt_at) WHERE status IN ('sent', 'failed')`, each built concurrently, in a migration of its own. Dead jobs already had `(died_at, id)`. Client secrets have none, since at most two work for each service account.
- **The server runs them.** `server::Sweeper` (`server/src/retention.rs`) is one of the background workers, so `bento serve` runs it unless `APP_RUN_WORKERS=false`, and `bento work` does. It sweeps as the instance starts, then every hour. It runs each use case again while its batch comes back full, until shutdown. A module that fails is logged, and the others are swept all the same. It logs how many rows it deleted from each table, and nothing they held.
- **Periods are settings**, in whole days from 1 to 3650. Any other value stops the server at start, naming the variable. A project that must keep records longer lengthens them; one that keeps less shortens them.

### Rejected

- **`pg_cron`, or SQL that the project schedules.** It needs an extension that not every managed database offers, runs outside the code and its tests, and must know every module's database (`<MODULE>_DATABASE_URL`).
- **A recurring job on the job queue.** There are no recurring jobs ([not included](../architecture.md#not-included-yet)), and none is needed: a sweep that two instances run at once costs no more than one.
- **One `DELETE` for each table.** The first sweep of a table that grew for months would hold its locks, and write to the WAL, for as long as it takes.
- **Deleting a session's tokens together, once its last one expired.** It would catch a reused token for the session's whole life. But a session refreshed every day for years keeps every token it used, so the table would still grow without a limit.
- **A command, `bento sweep`, that the project schedules.** Every deployment would need a scheduler for it, and every instance already runs the workers. A command can call `Sweeper::sweep` if a project wants one.
- **One period for every table.** A dead job waits for an admin, who may be away; a token waits for no one. Projects also answer to different rules for each.

## Consequences

- Tables that grow with use now stop growing once their retention period has passed, and email addresses leave the outbox 30 days after their email went, by default.
- **An old refresh token ends its session for its lifetime plus the retention period** (60 days by default), not forever: a reuse of it ends the session, and so does signing out with it. After that it is unknown: still refused, with `identity.invalid_refresh_token`, and signing out with it answers as for any unknown token, ending nothing, even while the session goes on with a newer token. Its access tokens expired long before. Lengthen `AUTH_TOKEN_RETENTION_DAYS` to keep that longer.
- **A secret deleted by the sweep is unknown:** revoking it again answers 404 `identity.unknown_client_secret`, where it answered 204 before. An email link whose token was deleted is refused as an unknown token, as an expired one was.
- **An admin has 90 days to act on a dead job.** A `files:DeleteContent` job deleted then leaves its content in the store, and nothing names its key any more: a job that dies logs its error, not its payload. A removal that cannot be queued leaves its content too, but logs its key ([KI-07](../product/known-issues.md)).
- Backups and replicas keep deleted rows for as long as the project keeps them; a restore brings them back until the next sweep.
- Rows of the built-in accounts that a deployment kept before it moved to an identity provider are not swept.
- A module that adds a table that grows with use gives it a retention period the same way: a port method, a use case only the system runs, a setting, and a line in `Sweeper`.
