# Runbook

| Field | Value |
|---|---|
| Document ID | DOC-17 |
| Product or service | bento-rs, the Rust API template: its first release (0.1.0) |
| Owner | Maintainer |
| Reviewers | Maintainer, in pull request review |
| Status | Draft |
| Version | 0.1 |
| Last reviewed | 2026-12-06 |
| Review trigger | After an incident or an exercise, and when a command, a log line, an adapter, a dependency or the operator role changes |
| Related work | [Build and deployment](build-and-deployment.md), [threat model](threat-model.md), [known issues](known-issues.md) |

None of these procedures, written from the code at `c615b15`, has been exercised on a deployment: the [exercise record](#exercise-record) lists what ran elsewhere. A project renames `bento`, puts in its platform's commands, names its operators, and records each exercise.

## Purpose and trigger

RB-01 to RB-09 follow, each with its trigger. RB-07 is urgent, and so is RB-06 when every email fails. RB-01, RB-02 and RB-09 are planned, and RB-03 and RB-04 only diagnose.

The commands are for 0.1.0 on Docker. In development, use `cargo run -p server -- <command>`. C-SERVE, C-WORK and C-CLI are the [C4 model](c4.md)'s `bento serve`, `bento work` and one-off commands. No alerts ship ([observability plan](observability-plan.md)). For a suspected security incident, start with [Cybersecurity procedure selection](#cybersecurity-procedure-selection). The owner is the project's operator, and the Maintainer in the template. Backup: Unknown.

## Prerequisites and safety boundaries

- **Access:** the platform, to run the image, read logs and restart; the secret store; `curl`, `jq` and `psql` with read access; and `aws` or `rabbitmqctl` where used. Writes need the project's change authority: Unknown.
- **Target:** confirm the environment, and use the service's image. One-off commands install their own version's built-ins, and migrate while `DATABASE_RUN_MIGRATIONS=true`. Where the instances connect as a role that may only read and write rows ([two database roles](build-and-deployment.md#two-database-roles)), `migrate` runs with the migration role's database URLs, and the other commands with the instances' settings, `DATABASE_RUN_MIGRATIONS=false` among them.
- **Stop** when an observation differs from the one expected. Migrations, deletions and revocations cannot be undone.
- **Evidence** goes in the project's incident record, without email bodies ([KI-04](known-issues.md)), tokens or connection strings.
- **Logs:** RB-04 reads the JSON log lines that the image writes (`LOG_FORMAT=json`). A service that logs with `LOG_FORMAT=pretty` gives it nothing to match, and no error: set `LOG_FORMAT=json` and restart before using it.
- **Placeholders:** `<image>`; `<env file>`, the environment's configuration; `$DATABASE_URL`, or a module's own, such as `JOBS_DATABASE_URL`; and `$API` and `$AUTH`, which an admin with a built-in account sets as below. In development, `API=http://localhost:8080`.

```sh
API=https://api.example.com
read -rs PASSWORD
TOKEN=$(printf '%s' "$PASSWORD" | jq -Rs '{email: "admin@example.com", password: .}' \
  | curl -s "$API/api/v1/auth/sign-in" -H 'content-type: application/json' -d @- | jq -r .accessToken)
unset PASSWORD
AUTH=$(mktemp) && printf 'authorization: Bearer %s\n' "$TOKEN" > "$AUTH" && unset TOKEN
```

`$AUTH` is a file that only you can read, which `curl -H @"$AUTH"` sends as a header: the password and the token never appear in a command's arguments, which other users of the machine can read. `read` and `printf` are built into the shell. Delete the file when done: `rm "$AUTH"`. The token lasts 15 minutes by default. With `AUTH_PROVIDER=oidc`, it comes from the provider.

## Diagnose

### RB-03 Check health

**Use** after any change, on a failing probe, or on reported errors. NOT RUN.

1. `curl -s -i "$API/health/live"` answers 200. If not, the process or its route is down.
2. `curl -s -i "$API/health/ready"` answers 200. A 503 logs "readiness check failed", naming the database: RB-07.
3. The instances logged "listening" (C-SERVE) and "running background jobs". With "background workers off" and no C-WORK, start `bento work`. Each logged "starting" with the `version` and `commit` that you deployed; `commit` is `unknown` in a binary built without `GIT_COMMIT`. Where C-WORK has `APP_HEALTH_PORT`, `curl -s -i "http://<worker>:$APP_HEALTH_PORT/health/live"` and `…/health/ready` answer 200. A 503 from liveness logs "liveness check failed", naming the worker that has stopped or is stuck: restart that instance. A 503 from readiness logs "readiness check failed", naming a database or the job worker's queue: RB-07.
4. The log has no new "the request failed", "internal error", "claiming jobs failed", "queuing jobs for overdue emails failed" or "the job died; …". These lead to RB-04 to RB-07.
5. With the Postgres queue, `psql "$DATABASE_URL" -c "SELECT kind, count(*) FROM jobs.jobs WHERE run_at < now() - interval '5 minutes' GROUP BY kind;"` returns no rows. Rows: the workers are not running, claiming or keeping up.
6. `psql "$DATABASE_URL" -c "SELECT count(*) FROM notifications.notifications WHERE status = 'pending' AND created_at < now() - interval '40 minutes';"` returns 0. Otherwise: RB-06. An email's eight tries end within that, so one that is still pending has waited for its job.
7. `curl -fsS "$API/api/v1/jobs/dead?limit=1" -H @"$AUTH" | jq -r '.items[0].diedAt // "none"'` prints `none`, or a time before the change. The list is newest first, so a later time is a new dead job, however many there were: RB-05. curl's `returned error: 403` is no answer: the token may not read the kind of the newest dead job ([ADR 0071](../adr/0071-ask-about-each-item-a-list-returns.md)), so check again with one that may read every kind, such as an admin's.
8. `curl -s "$API/api/v1/users/me" -H @"$AUTH"` answers 200. A 401: the token is refused (RB-08, if `AUTH_JWT_SECRET` changed, and `AUTH_JWT_PREVIOUS_SECRETS` does not list the secret it replaced). A 500: RB-04.
9. `curl -s -o /dev/null -w '%{http_code}\n' "$API/api/v1/audit/changes?limit=1" -H @"$AUTH"` prints `200`. The one list of changes reads every module's records on each page, each through its module's reader, and `/health/ready` checks only that the readers answer. A 500 logs "internal error" with "could not list the <module> module's records of changes": that module's reader lacks the table, as a replica that has not yet replayed a migration does, or its login cannot read it. Wait for the replica, or let the login read the table.

**Verify:** each step as expected, on every instance.

### RB-04 Find a request's logs and trace

**Use** when a request failed, with the `x-request-id` of its response. Every response has one, timeouts included. NOT RUN.

1. `docker logs <container> 2>/dev/null | jq -c -R 'fromjson? | select(any(.spans[]?; .request_id == "<id>"))'`. At the default `RUST_LOG`, a success writes nothing, a 5xx writes "the request failed", and an internal error writes "internal error", with its details. To log every request, add `tower_http=debug` to `RUST_LOG`.
2. Search the tracing backend for the lines' `trace_id`, present while traces are exported. The jobs that the request queued link to it.
3. With Sentry, search for the tag `request_id:<id>`.

**Verify:** the cause is found: RB-07 for a dependency, or else a defect to report. Restore `RUST_LOG`.

## Remediate

### RB-01 Deploy a new version and apply migrations

**Use** for a release, once CI has passed, the image is pushed, and a restore point exists for every database that a migration changes, modules' own included. It adds checks to the [deployment procedure](build-and-deployment.md#deployment-procedure). NOT RUN.

1. `git diff --name-status <deployed>..<new> -- 'modules/*/infrastructure/migrations/*'` shows only `A` lines. On `M` or `D`, do not deploy. A first deployment leaves out steps 1 and 2.
2. For each module that gains a migration, such as `files`, `psql "$DATABASE_URL" -c "SELECT version, success FROM files._sqlx_migrations ORDER BY version DESC LIMIT 3;"` shows `success` true, and no version that the release lacks. With [two database roles](build-and-deployment.md#two-database-roles), connect as the migration role: the instances' role may be refused the history.
3. `docker run --rm --env-file <env file> <image> migrate` logs "migrations applied", and exits 0. With two database roles, `<env file>` holds the migration role's database URLs, and this step's SQL runs as that role too: the instances' role does not see when another process that migrates started, and may not drop an index that `migrate` made. Processes that migrate at once take turns: while another migrates, it logs "another process is migrating this database; waiting for it to finish", and waits, and `SELECT a.pid, a.application_name, a.backend_start FROM pg_locks l JOIN pg_stat_activity a USING (pid) WHERE l.locktype = 'advisory' AND l.classid = 1650814580 AND l.objid = 1869441383 AND l.objsubid = 1 AND l.granted AND a.datname = current_database();`, on the module's writer, names the process it waits for. The answer is a snapshot: that process may have finished since, so the query alone is no reason to end a session. It waits until the lock is free or, where its session sets `lock_timeout` or `statement_timeout`, until the smaller has passed, and then exits 1 with "waited …, the session's lock_timeout, for another process to finish migrating this database", which names the session that holds the lock. To bound a wait, set `lock_timeout` for the process, such as with `options=-c%20lock_timeout%3D5min` in the query string of `DATABASE_URL`, and of each module's own. It also bounds each wait of the migrations' statements for a lock, where a migration sets no `lock_timeout` of its own: a `CREATE INDEX CONCURRENTLY` that waits longer for older transactions to end fails with "canceling statement due to lock timeout", and leaves its index invalid. `statement_timeout` would also stop any statement of a migration that runs longer, such as an index build. Where the deployed release is from before #152, a process of it waits for sqlx's lock within a statement, and can deadlock with this one ([KI-26](known-issues.md)): while it runs, a rerun included, start no other process that migrates: no second `migrate`, and no instance, old or new, or one-off command with `DATABASE_RUN_MIGRATIONS=true`; block the starts and automatic restarts of old instances that still have it. On exit status 1, the error names the module and the migration that rolled back. After "canceling statement due to lock timeout", run it again once the long transactions end, and after "waited …", once the process that it names has finished. After a failed `CREATE INDEX CONCURRENTLY`, or "already exists" from a `-- no-transaction` migration, drop the index that the failed migration names, and only that one, on its module's writer, once its history and its state match the [guide](../guides/change-the-database-schema.md#when-a-migration-fails)'s checks. Otherwise escalate, and fix forward. Where processes migrate at start, leave out this step.
4. Step 2's query shows the new versions. With two database roles, [their check](build-and-deployment.md#two-database-roles) returns no rows in each database: a row means that a table lacks a grant, which its module's requests need. A project that took the optional revokes runs them on each table of changes and each history that the release added, since the defaults grant them in full: the section's query for the histories then returns no rows in each database.
5. Roll out C-SERVE, then C-WORK, with `DATABASE_RUN_MIGRATIONS=false`; where step 3 was left out, with `DATABASE_RUN_MIGRATIONS=true`, and the new instances take turns to migrate. There, where the deployed release is from before #152, while a migration that builds an index `CONCURRENTLY` is pending, start no old instance until the first new one is ready, let the platform restart none, and run no one-off command of the old release ([KI-26](known-issues.md)). Then check step 4. If a new instance exits or stays unready, stop, and keep the old ones running. A new instance is ready once its databases answer, even while a replica lacks a table that a new migration created: before the new instances take traffic, run RB-03 step 9 against one of them, at its own address. Where either release is from before #36, from the first new instance on, start no old one, and let the platform restart none ([KI-14](known-issues.md)). Keep producers from queuing new kinds while any pre-#36 worker is still running: stop those workers before enabling the producers, or use a gate that keeps those jobs out of the queue until they stop. For a rollout that retires a built-in policy, block older starts and restarts as in [mixed versions](build-and-deployment.md#configuration-and-data-changes). Otherwise an old instance may start, with `DATABASE_RUN_MIGRATIONS=false` once the new migrations ran: it leaves the newer built-ins, with the WARN "built-in roles and policies that a later revision of them wrote are left as they are", and the newer jobs it claims, with the WARN "this release does not know the job's kind, and leaves it for one that does".

**Verify:** RB-03, and no job dead because "no module declares the job kind … any more" or "workers that do not know the job kind … passed it over". The rollback limits are in [Failure and recovery](build-and-deployment.md#failure-and-recovery).

### RB-02 Give the first admin a role

**Use** when no admin can act. After a lockout, start with the repair, at the end. NOT RUN.

1. The person signs up: `printf '%s' "$PASSWORD" | jq -Rs '{email: "admin@example.com", name: "Admin", password: .}' | curl -s -i "$API/api/v1/auth/sign-up" -H 'content-type: application/json' -d @-` answers 201. With an identity provider, they call `GET /api/v1/users/me` once instead.
2. A 409 with `users.email_taken` says only that an account has the address, not whose it is: someone else may have signed up with it. Stop if neither of these can be done:
   - With built-in accounts, the person signs in to it with their own password, or, if they cannot, resets the password through the email sent to the address. A reset that answers 204 signs out whoever else was in the account, on every instance that shares the list of revoked tokens; after any other answer, request a new link and reset again. Where the instances do not share a list that keeps every entry ([KI-20](known-issues.md)), wait `AUTH_ACCESS_TOKEN_TTL_SECS`, 15 minutes by default, before step 4.
   - With an identity provider, which has the passwords, there is no reset here. Give the role first to someone whose own call answers 200, on an account that they made. As an admin, they then settle whose the account is, and free the address if it is someone else's, as the [guide](../guides/use-an-identity-provider.md#users-and-their-identities) says.
3. With their own token, the person reads the account's id: `GET /api/v1/users/me` answers 200 with the `id` and their address. They give the id to the operator in person, or over a channel where the operator knows that it is them. The operator never looks it up by address, in the database or in `GET /api/v1/users`: that finds whoever signed up with the address ([ADR 0100](../adr/0100-give-a-role-by-the-users-id-never-by-an-address.md)). Behind an identity provider, stop if their identity was linked, at the provider or here, to an account that another one had made ([a role given by address](#cybersecurity-procedure-selection) says how to list an account's identities): that one still signs in to it, so settle first whose the account is, as in step 2.
4. `docker run --rm --env-file <env file> <image> grant-role <user-id> admin` prints "admin@example.com has the admin role, from their next request.", with the person's address. Stop on "no user has the id …". With [two database roles](build-and-deployment.md#two-database-roles), `<env file>` is the instances', with `DATABASE_RUN_MIGRATIONS=false`: with `true`, the command stops at start with "permission denied for database". If it prints another address, the id was another user's. A `\u{…}` stands for a character that is not plain ASCII, which may be invisible or look like another: unless the person's address has it, this is another address too. Repeat steps 3 and 4 with the right id. Then have the new admin take the role from the other user, as below, and undo what they did with it, as in step 4 of [a role given by address](#cybersecurity-procedure-selection).

**Verify:** with their token, `GET /api/v1/jobs/dead?limit=1` answers 200, not 403. Undo with `DELETE /api/v1/users/<id>/roles/admin`.

**After a lockout,** first repair the two roles that a new account with the role holds, `admin` and `authenticated`: until then, step 3 may answer 404. Run these as in step 4: `attach-policy admin AdministratorAccess`, `attach-policy authenticated UsersSelfService`, and `detach-policy <role> <policy>` for each policy that keeps an admin from working. `psql "${ACCESS_DATABASE_URL:-$DATABASE_URL}" -c "SELECT r.name AS role, p.name AS policy, p.document FROM access.role_policies rp JOIN access.roles r ON r.id = rp.role_id JOIN access.policies p ON p.id = rp.policy_id WHERE r.name IN ('admin', 'authenticated');"` lists what is on both: look for a `Deny`. An admin who lost the role then gets it again, by steps 3 and 4. Where their account still cannot act, such as by a policy of its own, or is gone, give the role to a new account. These commands and `grant-role` check no token and queue no job, so they run while the identity provider or RabbitMQ is down; they need Postgres.

### RB-05 Handle dead jobs

**Use** on "the job died; an admin can retry it", or RB-03 step 7, with an admin's token or `JobsFullAccess`. In 0.1.0 the kinds are `files:DeleteContent`, whose payload is `{"key": "<key>"}`; `users:EraseUserData`, which erases a deleted user's data, whose payload holds their id, their address, when they were deleted and who deleted them (`deletedBy`), and on its last pass `lastPassAt` ([ADR 0042](../adr/0042-erase-a-user-in-every-module.md)); and `files:EraseOwnerFiles`, which deletes the next files of a deleted user, whose payload is their id. Since #56 there is also `notifications:SendEmail`, which sends an email of the outbox, whose payload is `{"notification": "<id>"}`: the outbox says why it was not sent, and [RB-06](#rb-06-email-that-is-not-delivered) reads it ([ADR 0103](../adr/0103-send-email-through-jobs.md)). NOT RUN: the API is tested in memory ([`jobs.rs`](../../server/tests/api/jobs.rs)).

1. List them, newest first: `curl -s "$API/api/v1/jobs/dead?limit=20" -H @"$AUTH" | jq`, with `&kind=<kind>` or `&after=<nextCursor>`.
2. Inspect one: `curl -s "$API/api/v1/jobs/dead/<id>" -H @"$AUTH" | jq` shows its payload, attempts, death time (`diedAt`), and `error`. Note both `diedAt` and `error` for the comparison in **Verify**. A 404 with `jobs.not_found`: it was retried or deleted already.
3. Fix the cause first: RB-07, a setting, or a defect.
4. Retry: `curl -sS -w '\nHTTP %{http_code}\n' -X POST "$API/api/v1/jobs/dead/<id>/retry" -H @"$AUTH"` shows the response body and status.
   - **202:** the job was queued with all its tries again. Confirm its next try succeeds as described in **Verify**.
   - **409 `jobs.still_queued`:** this request queued nothing. If the original worker is still removing the job from the queue, wait until the original queue entry is gone before retrying. If an earlier request already queued a retry, let it run.
   - **409 `jobs.kind_not_declared`:** the job stays dead. Retry once a release that declares its kind serves `$API`.
   - **500:** check RB-07 and whether the retry was queued before sending another request. The queue may have accepted it before the request failed to remove the dead record.
5. Delete a stale record after the checks in **Verify**, or discard a job that must never run: `curl -s -o /dev/null -w '%{http_code}\n' -X DELETE "$API/api/v1/jobs/dead/<id>" -H @"$AUTH"` prints 204. When discarding an uncompleted `files:DeleteContent` job, remove the key from the store first ([KI-07](known-issues.md)). Discarding an uncompleted `users:EraseUserData` or `files:EraseOwnerFiles` job leaves what it had left to erase: retry it instead, once the cause is fixed. Discarding a `notifications:SendEmail` job loses nothing: the outbox keeps what became of its email, and a retry of one whose email was given up on sends nothing. The two erasure kinds wait for you however long that takes; the sweep deletes the others `JOBS_DEAD_RETENTION_DAYS` after they died, a `files:DeleteContent` job with the only record of its key.

A job that died because "for 24 hours, workers that do not know the job kind … passed it over" waited a day for a release that knows its kind, as after a rollback, or after its kind was removed: delete it if no release will process it. A job that died because "no module declares the job kind … any more" was claimed by a worker from before #36. For either reason, retry only when at least one worker and the release where `$API` answers declare the kind, and every worker that can claim the retried job either declares it or passes unknown kinds over. Stop or isolate any incompatible pre-#36 worker first. The API can still return step 4's 409 if its release does not declare the kind.

**Verify:** first confirm that the next try for this job ID, in the span `job <kind>`, ended with `job.outcome` `done`. If a dead record for the same job ID is still listed, fetch it again as in step 2 just before deleting it. Delete it using step 5 only if both `diedAt` and `error` match what you noted in step 2. If either differs or you cannot verify a match, keep the record and investigate the failure. The comparison reduces the risk, but the API deletes by job ID and does not support conditional deletion: a newer record could replace the one you checked before the delete reaches the API. After deleting, list the dead jobs again and confirm the record is gone.

### RB-06 Email that is not delivered

**Use** when a user gets no verification or reset email, or when a `notifications:SendEmail` job died (`curl -s "$API/api/v1/jobs/dead?kind=notifications:SendEmail" -H @"$AUTH" | jq` lists them): its payload names the email's `id` in the outbox, and neither it nor its error says why the email was not sent, or to whom. Never select `body`: a pending email's holds a working link ([KI-04](known-issues.md)). NOT RUN.

1. A worker runs: "running background jobs" is in the log. If not, start `bento work`, or set `APP_RUN_WORKERS=true`.
2. `psql "$DATABASE_URL" -c "SELECT id, status, attempts, last_error, created_at, next_attempt_at, sent_at FROM notifications.notifications WHERE recipient = 'user@example.com' ORDER BY created_at DESC LIMIT 5;"`, with the address in lower case, or `WHERE id = '<id>'` for a dead job's email. No row: nothing was queued, and a reset for an unknown address sends nothing. `sent`: the provider took it, or, with `MAIL_TRANSPORT=log`, it was only logged; bounces are not recorded. `pending` with attempts: each attempt counts as it starts, so the last may still be under way, or may have ended with no outcome saved, as when its worker stopped; its job tries it again 15 seconds after the first failure, then after twice as long each time, up to 16 minutes, each wait cut by up to half, or 5 minutes after the try began when its worker stopped (RB-07). With 8, it is not sent again: the eighth's outcome settles it, or, with none saved, the next try marks it `failed` unsent ("out of tries"). `pending`, and `created_at` over 40 minutes ago: no worker runs (step 1); or the queue does not answer, and the log has "queuing jobs for overdue emails failed" (RB-07); or a worker does not reach the outbox's database, and its log has "the outbox failed before an email could be sent" (RB-07); or the workers are behind, and its job waits for a turn: each process sends a quarter as many emails at once as `JOBS_CONCURRENCY` or `DATABASE_MAX_CONNECTIONS`, whichever is less, so run more of `bento work`, or raise both; or its dead jobs say "the outbox does not hold it for this try": the clock of the server that ran them is over 4 minutes behind the database's, so set it right. `failed`: refused, or eight attempts failed, as `last_error` says, or the eighth never ended ("out of tries"); it is never sent again, not even by a retry of its dead job. A dead job whose email is `sent`, or `pending` for now, lost nothing: a pending one gets another job.
3. Fix the transport's settings, and restart the processes that run workers.
4. The user asks again: `POST /api/v1/auth/resend-verification` while signed in, or `POST /api/v1/auth/request-password-reset` with `{"email": "user@example.com"}`.

**Verify:** `psql "$DATABASE_URL" -c "SELECT status, count(*) FROM notifications.notifications WHERE created_at > now() - interval '1 hour' GROUP BY status;"` shows `sent` rising, and no new `failed`.

### RB-07 A dependency is down

**Use** when RB-03 or the log points at a dependency, confirmed from outside, such as with `psql "$DATABASE_URL" -c 'SELECT 1'`. NOT RUN.

| Down | What the service does | What to do |
|---|---|---|
| Postgres, also the queue with `JOBS_QUEUE=postgres` | No command starts. Requests that need it fail with 500, or 503 at the timeout. `/health/ready` answers 503 everywhere, even if only a reader is down. Features read as off, and the workers log errors. The pools reconnect by themselves | If only a reader is down, unset `DATABASE_READ_URL`, or the module's own, and restart. Set it again later |
| The cache server, `CACHE_URL` or `IDENTITY_CACHE_URL` | Every request with an access token fails with 500, since the list of revoked tokens cannot be read. Signing in, signing up, asking for a reset or verification link and asking for a token fail with 500 too, since their attempts cannot be counted ([ADR 0038](../adr/0038-limit-attempts.md)), though over GraphQL signing in, signing up and asking for a reset answer HTTP 200, with an error whose `extensions.code` is `INTERNAL_SERVER_ERROR`; refreshing works, but its tokens fail. Orders are slower: "the cache failed; it is skipped for 5s at a time until it answers". A server that answers but refuses the list's script, or, where this server keeps the accounts, what reads the list or, with a limit on attempts on, the script that counts attempts, as an ACL or cluster mode may, stops `serve` and `work` as they start, with "the cache at IDENTITY_CACHE_URL refused the command", or `CACHE_URL`, and what it answered, such as `NOPERM`; on one whose ACL changed under running instances, each sign-out, password reset, reuse of a refresh token, revocation of a client secret and deletion of a user fails with 500, and so does each sign-in, sign-up, request for a link and request for a token where it refuses the attempts' script, and every request with an access token where it refuses `INFO` or `MGET`. A refused command fails alone: the cache is not skipped, and other requests with an access token still work. Each cache logs "the cache refused a command; …", naming the variable and what the server answered, such as `NOPERM`, once every 5 s at most; where the server refuses the orders cache's `GET` and `SET`, as one whose ACL gives only the identity module's keys their commands does, orders are slower, since each placement asks the users module ([ADR 0096](../adr/0096-pause-the-cache-only-when-its-server-does-not-answer.md)). A deletion's `users:EraseUserData` job still deletes the account and erases every module's data, the user's sessions, email links, password and provider links included, and queues its last pass; but the user's access tokens work until the list answers or they expire, and each try of the job, and of its last pass, fails until then | Bring the server back. Where "the cache refused a command" says `NOPERM` for a module's cache, let the URL's user run the cache's commands on that module's keys: `GET`, `SET` and `DEL` on `<module>:*`, such as `orders:*`; where it says `OOM`, give the server memory, and `MISCONF`, fix what stops it saving to disk. Nothing needs restarting: each command is sent. For a refused script, let the URL's user run `EVAL`, and `PTTL` and `SET` on `identity:revoked:session:*` and `identity:revoked:principal:*`, and, where this server keeps the accounts and a limit on attempts is on, `GET`, `INCR`, `PTTL` and `PEXPIRE` on `identity:attempts:*`, then start the instances again: as they start, they run the list's script on one key of each kind, and, there, the attempts' script on one key of its kind, each for a second, so a start that passes shows that the list can be written and attempts counted ([ADR 0074](../adr/0074-stop-a-deleted-users-tokens-as-the-account-is-deleted.md)). Where this server keeps the accounts, it shows that the list can be read too, which takes `INFO`, with a `run_id` in its answer, `MGET` on `identity:revoked:*`, and `EVAL`, `GET` and `SET` on `identity:revoked:began` and `identity:revoked:run_id`; a server in cluster mode refuses that ([ADR 0099](../adr/0099-begin-the-list-of-revoked-tokens-again-when-its-server-restarts.md)). The erasure jobs of users deleted meanwhile list them at their next try. One that died first, past its 20 tries, waits as a dead `users:EraseUserData` job, as does its last pass, whose payload holds `lastPassAt`: retry each, as [RB-05](#rb-05-handle-dead-jobs) says, once the instances run the script; deleting the user again answers 404, since the account is gone. Once it has restarted, failed over, been restored from a backup or lost its data, the list begins again by itself, with the WARN "the list of revoked access tokens begins again: …", and clients refresh once ([ADR 0099](../adr/0099-begin-the-list-of-revoked-tokens-again-when-its-server-restarts.md)). "… begins again for this instance alone: …" says that the server refuses to write, as one may that took over with too few replicas (`NOREPLICAS`) or no memory left: requests with a new token work, but signing in and out fail until it writes, so give it what it lacks. A new or emptied server that refuses to write logs no such WARN, only that it refused a command, and every request with an access token fails with 500 until it writes. Where an instance logs the ERROR "the list of revoked access tokens began later than this instance's clock has it: …", every token that it issues gets a 401 for `ahead_secs` seconds more: its clock is behind, or that of the instance that began the list is ahead. `identity:revoked:began` holds the second by the latter, a Unix time. Put the wrong clock right, and, if it was ahead, then have the list begin again as follows. Where the server may miss entries though it never stopped, as a virtual machine put back to a snapshot of its memory, or a primary that was cut off and takes over again without having copied its replacement's data, stop all `serve` and `work` instances, wait one minute, and delete `identity:revoked:began` on the writer with the command that the [image guide](../guides/run-the-image.md#3-run-it-in-kubernetes) gives for moving the list: `redis-cli -u` for a TCP URL, without its username, password, `@` separator and query string, and over TLS with the `redis-cli` of Redis 8.12 or later, or from the server's own private network; or `redis-cli -s` for a Unix socket, with its path and database. Supply any password through `REDISCLI_AUTH`, since others on the machine can read command arguments. Then run the same command with `EXISTS` in place of `DEL`, and restart the instances only once it prints `0`: anything else means that the key is still there, so check the command and delete it again. This assumes their clocks differ by less than a minute. If you delete the key while instances are running, tokens issued within the relative clock skew before deletion may still work until they expire. Follow the [image guide](../guides/run-the-image.md#3-run-it-in-kubernetes) to verify the marker. Last resort, if it stays down: give the identity module a list in memory. Unset `IDENTITY_CACHE_URL` and `IDENTITY_CACHE_READ_URL`, and also `CACHE_URL` and `CACHE_READ_URL`, even when they name another server, since the module inherits them and a replica alone stops the start; for that reason, unset too each `<MODULE>_CACHE_READ_URL` set without its `<MODULE>_CACHE_URL`, whose writer is `CACHE_URL`. Every module then caches in memory, but one with a `<MODULE>_CACHE_URL` of its own. Restart every instance. Each keeps its own list, which refuses every token issued before it started, and a sign-out reaches only the instance that took it ([KI-20](known-issues.md)); each also counts attempts on its own, so a caller gets each limit once per instance. To go back, follow the [image guide’s procedure for moving the list](../guides/run-the-image.md#3-run-it-in-kubernetes), including stopping every instance and clearing the marker on the writer before restarting. Otherwise, a token signed out in memory meanwhile can work again until it expires |
| The blob store | Uploads and downloads fail with 500. `files:DeleteContent` jobs are retried, then die. With `FILES_STORAGE=local`, `serve` and `work` do not start while they cannot write in `FILES_LOCAL_DIR`, a full volume included | On a full volume, free space or grow it first: no worker starts to delete contents until then. Afterwards, RB-05 |
| The mail provider | Emails are queued, and each is tried eight times over 16 to 32 minutes, so an outage over about 16 minutes may fail some of those it caught, and one over 40 minutes fails those queued as it began. A refusal fails one at once. Each that fails leaves a dead `notifications:SendEmail` job | Optionally, switch `MAIL_TRANSPORT` to a second provider, and restart the workers. Afterwards, RB-06 |
| SQS or RabbitMQ | With RabbitMQ, `serve` and `work` do not start; `migrate`, `grant-role`, `attach-policy` and `detach-policy` do, since they queue no job. A running C-WORK's readiness answers 503 while its claims fail. Queuing fails, within 6 seconds even when the broker holds whoever publishes, as RabbitMQ does while it is short of memory or disk. Deleting a user then answers 500, before it has changed anything. Deleting a file succeeds, and leaves its content behind: "could not queue the removal of a deleted file's content; it is left behind". When the blob store fails too, an upload whose record was not saved names its content's key in "could not remove the content of a file whose record was not saved", before it tries to queue the removal; the removal may not have been queued if "could not queue the removal of the content of a file whose record was not saved; it may be left behind" follows, or if the upload answered 503 `request.timeout` first. A failed queue call does not prove that nothing was queued: the broker may have taken the job and its confirmation been lost, or take it within the next minute, and a worker then removes the content, or erases the user, all the same. Deleting a key that is already gone does no harm. No email leaves meanwhile: each waits in the outbox, the request that queued it succeeds, and the log has "could not queue the job that sends an email; the email waits in the outbox, and gets its job within 11 minutes, or once the queue answers again", then "queuing jobs for overdue emails failed" every minute | Afterwards, delete the keys that those warnings name ([KI-07](known-issues.md)). Emails need nothing: those that have waited 10 minutes get their jobs within about a minute of the queue's return, and the others once they have, though a link in one may have expired by then |
| The identity provider | `serve` does not start; `work` and the other commands do, since they check no token. Running instances keep their cached keys. During the 60-second cooldown after a successful refetch, a token with an unknown key is treated as invalid without another fetch (401 with a Bearer `invalid_token` challenge on REST routes that require a user). After a failed refetch, a token with an unknown key returns 500 | For an invalid token, check its key and allow the cooldown to expire if the provider has just rotated keys. For a 500 on an unknown key, check provider reachability and retry when key fetching recovers |

Do not restart or add instances while Postgres or RabbitMQ is down, or, with `FILES_STORAGE=local`, while `FILES_LOCAL_DIR` cannot be written, nor `serve` instances while the identity provider is down: new ones cannot start, and running ones recover by themselves. So liveness must use `/health/live`. While only the identity provider is down, `work` instances start, and may be restarted or added, for a change of `MAIL_TRANSPORT` for example.

**Verify:** RB-03 on every instance, then RB-05 and RB-06.

### RB-08 Rotate a secret

**Use** on a schedule, a departure or a leak. For a leak, or where someone who left may have used the secret, see [Cybersecurity procedure selection](#cybersecurity-procedure-selection) first. Settings are read only at start. NOT RUN.

| Secret | Used by | Old and new together? |
|---|---|---|
| Database URLs | Every process; with [two database roles](build-and-deployment.md#two-database-roles), only `migrate` uses the migration role's | With a second role, if the database allows it, but for the migration role's (below) |
| Cache URL passwords | `serve`: the list of revoked tokens, and the orders example | Depends on the server; while instances disagree, a sign-out may not reach them all |
| `AUTH_JWT_SECRET` | With built-in accounts, every command but `migrate` | Yes, on a schedule: list the old one in `AUTH_JWT_PREVIOUS_SECRETS` until the tokens it signed expire ([guide](../guides/new-project.md#rotate-auth_jwt_secret)). After a departure or a leak, list nothing |
| `AUTH_ATTEMPTS_KEY` | With built-in accounts, every command but `migrate` | No: a new one starts every count of the attempt limits again |
| `MAIL_API_KEY`, `MAIL_SMTP_URL` passwords | The workers | Depends on the provider |
| `AWS_*` keys | Every process, with `s3` or `sqs`; the workers, with `MAIL_TRANSPORT=ses` | Depends on the account |
| `JOBS_RABBITMQ_URL` | All but `migrate` | Yes, with a second user |
| OTLP headers, `SENTRY_DSN` | Every process | Depends on the backend |
| A service account's client secrets | The program that signs in as it, not `bento` | Yes: two work at once, and the program rotates them itself ([guide](../guides/call-the-api-from-another-service.md#6-rotate-its-secrets)) |

The `AUTH_OIDC_*` settings are not secret. Passwords, refresh tokens, email-link tokens and client secrets are stored only as hashes.

1. List every consumer: C-SERVE, C-WORK, the one-off commands, and anything outside that shares the credential.
2. Issue the new credential, with the same scope: `openssl rand -base64 48` for `AUTH_JWT_SECRET` or `AUTH_ATTEMPTS_KEY`. The exception, on a schedule, is an `AUTH_ATTEMPTS_KEY` that is unset: give it the value that `AUTH_JWT_SECRET` has now, and every count goes on, where a new value would start each one again. That value stays a secret once `AUTH_JWT_SECRET` has another: replace it too when someone who knows it leaves, or it may have leaked.
3. Store it, and restart the consumers one by one. On Docker, that takes a new container, since `docker restart` keeps the settings that the old one was created with. Before you remove the old one, save its log, and see that its uploads are on a volume or in S3: both go with it. If one fails to start, give it the old value back, and stop. Never give back a value that leaked, or that someone who left knows: correct the new one. The other exception is an `AUTH_JWT_SECRET` that is the example `.env.example` once held: the server refuses it for every command that reads it, `grant-role`, `attach-policy` and `work` included, so recover forward with the new secret, and never give an older binary the example to bring it back.
4. Check through the service: readiness, an email sent, a download, a job done, telemetry arriving, or RB-03 step 8.
5. Revoke the old credential.
6. Check that it is refused, and that RB-03 passes. A failure now means step 1 missed a consumer.

With two database roles, an administrator rotates each in its own way, on every server that has it:
- **The instances' role.** In step 2, the new one is a member of `app_instance`, which it gets its grants from: `CREATE ROLE <new> LOGIN IN ROLE app_instance;`, then `\password <new>`. Step 5 is `ALTER ROLE <old> NOLOGIN;`. A member may be dropped after step 6, but never `app_instance`, which holds the grants.
- **The migration role** gets no second one, which would own what it creates, without the defaults' grants to the instances. While no `migrate` runs, an administrator signed in as another role, one that may alter this one, runs `ALTER ROLE <role> NOLOGIN;`, ends its sessions as below, and only then sets the new password with `\password <role>` and runs `ALTER ROLE <role> LOGIN;`: a session still open could change the password too. Where no other role may alter it, as with a server's only superuser or a managed service's main login, sign in as the role itself, set the password and end its other sessions, again until there was none to end, and check that the new password signs in.
- **The sessions that a role has open** go on without its login or its password. Before step 6, end them on every server, the replicas included, as a superuser, as the role itself, or, where the role is no superuser, as a member of `pg_signal_backend`: `SELECT pg_terminate_backend(pid) FROM pg_stat_activity WHERE usename = '<role>' AND pid <> pg_backend_pid();`, again until it returns no rows.

For `AUTH_JWT_SECRET`, follow the [guide](../guides/new-project.md#rotate-auth_jwt_secret), which also says what a server without a cache server does:
- **On a schedule**, while everyone who knows the old secret may still have it. First set `AUTH_ATTEMPTS_KEY`, if it is unset, or the new secret starts every count of the attempt limits again. Then set the new secret, and list the old one in `AUTH_JWT_PREVIOUS_SECRETS`, so that the restarted instances still read the tokens that it signed. Until the last restart, an instance not yet restarted refuses the tokens that the new secret signs, and their clients refresh, unless every instance listed the new secret first, as the guide says. Step 5 removes the old secret, one access-token lifetime (`AUTH_ACCESS_TOKEN_TTL_SECS`) after the last restart; until then, each start logs a WARN that begins "AUTH_JWT_PREVIOUS_SECRETS is set". Where step 3, or a rollback before step 5, gives the old secret back, swap the two settings' values: the server does not start with a secret that is in both, and once swapped, the tokens that either signed still work.
- **After a departure or a leak**, list nothing, and remove the old secret if it is listed: whoever knows a listed secret can sign a token for any user. Set the new secret, with a new `AUTH_ATTEMPTS_KEY` if that is unset, holds the old secret or was exposed with it, and restart the instances in quick succession. Every token that the old secret signed is refused, and clients refresh (`POST /api/v1/auth/refresh`), since refresh tokens keep working, and no session ends. If an instance does not start, correct the new value: never give the old one back.
- **Step 6:** an instance accepts the secrets that its settings held when it started. So first check one `<env file>`: `AUTH_JWT_SECRET` is the new one, `AUTH_JWT_PREVIOUS_SECRETS` is unset, and `AUTH_ATTEMPTS_KEY` is the one for every instance. Then compare with that one file, by a hash, so that no secret is printed, the settings of every instance, and those that new instances and the one-off commands but `migrate`, which reads none of these, start with. On Docker, `docker inspect -f '{{range .Config.Env}}{{println .}}{{end}}' <container> | grep '^AUTH_' | sort | sha256sum` prints the same as `grep '^AUTH_' <env file> | sort | sha256sum`. Where an instance reads its settings from a store as it starts, as on Kubernetes, check too that it started after they changed there. Do not rely on a 401 for a token from before step 3: the token may have expired, as on a schedule it has by then, and without a cache server any restart refuses it.

**Verify:** step 6. Before step 5, roll back by restoring the old value, or, for `AUTH_JWT_SECRET` on a schedule, by swapping the two, and then finish as the guide says, so that the secret given up leaves the list. Never restore one that leaked, or that someone who left knows.

### RB-09 Change the job queue or the blob store

**Use** for a planned change, never during an outage. Neither change moves what the old adapter holds ([swapping an adapter](../architecture.md#swapping-an-adapter)). NOT RUN.

The queue:
1. Set up the new queue. [SQS](../guides/run-work-in-the-background.md#sqs): a standard queue, and any `maxReceiveCount` above 20, the most tries of any kind of job (`users:EraseUserData`'s). [RabbitMQ](../guides/run-work-in-the-background.md#rabbitmq): 4.4 or later, a delivery limit above 20, and a consumer timeout longer than the longest lease.
2. Start one drain worker, with the old settings and the command `work`.
3. Give every C-SERVE and C-WORK the new settings, and restart them.
4. Wait until the old queue is empty: `SELECT count(*) FROM jobs.jobs;`, `aws sqs get-queue-attributes --queue-url <url> --attribute-names ApproximateNumberOfMessages ApproximateNumberOfMessagesNotVisible ApproximateNumberOfMessagesDelayed`, or `rabbitmqctl list_queues -p <vhost> name messages`. SQS's counts are approximate, and lag about a minute behind: go on only once all three have read 0 on every check, a minute apart, for five minutes. A failing job can take about two hours of waits.
5. Stop the drain worker with SIGTERM. It logs "stopped".

The store, from a directory to S3, in a short maintenance window:
1. Create the bucket, with credentials or a role that may read, write and delete under the prefix.
2. `aws s3 sync <directory> s3://<bucket>/<prefix> --exclude '.*'`, where `<directory>` is `FILES_LOCAL_DIR` as mounted, while the service runs. The exclusion leaves out uploads in progress. This copies the bulk.
3. Stop every C-SERVE and C-WORK. Nothing uploads, deletes a file or removes content until step 5, and the deletions queued meanwhile wait in the queue.
4. `aws s3 sync <directory> s3://<bucket>/<prefix> --exclude '.*' --delete`. The bucket now holds what the directory holds and nothing else: the uploads made since step 2, and none of the contents deleted since.
5. Set `FILES_STORAGE=s3`, `FILES_S3_BUCKET` and `FILES_S3_PREFIX`, and `FILES_S3_ENDPOINT` outside AWS, everywhere, and start them. A deletion still queued, or a dead `files:DeleteContent` job retried later, removes its content from the bucket, where step 4 put it.
6. `GET /api/v1/files/<id>/content` of an older file answers 200. On a 500, with "file <id> has a record but no content under <key>", stop the service, and repeat step 4.
7. After the observation window, delete the directory.

The other direction is the same, with `aws s3 sync s3://<bucket>/<prefix> <directory>`, and `--delete` in step 4.

**Verify:** RB-03, an upload and a download, and a test file's deletion, which runs `job files:DeleteContent` from the new queue to `done`.

## Roll back or escalate

- Each procedure says how to undo it. Deployments follow [Failure and recovery](build-and-deployment.md#failure-and-recovery). There are no down migrations, a restored backup loses later writes, and sent emails, deletions and revocations are final.
- Escalate on a stop condition, a recovery past the project's limit, or a suspected security incident, to the project's on-call: both Unknown. Template defects go to the Maintainer, and vulnerabilities through [SECURITY.md](../../SECURITY.md).
- Give a timeline, the image and its commit, setting names but never values, request and trace IDs, and log lines and query results without bodies or tokens.

## Verify recovery

RB-03 on every instance is the check: the probes, sign-in and the one list of changes answer 200, errors are no more frequent than before, no job waits more than 5 minutes and no email is pending after 40, and none newly dies or fails. After RB-01 or RB-09, the migrations are applied, and older files download. The window is the project's: Unknown. Result: NOT RUN.

## Communication and follow-up

- The template has no incident process: a project links its own. Record each change with its time, and after each use update the exercise record and any step that differed.
- **Findings, open for the Maintainer:**
  - a failed email is never sent again, not even by a retry of its dead job ([`send_email.rs`](../../modules/notifications/application/src/send_email.rs), [ADR 0103](../adr/0103-send-email-through-jobs.md));
  - nothing ends every session at once: a new `AUTH_JWT_SECRET` leaves refresh tokens working ([`config.rs`](../../shared/platform/src/config.rs#L440-L442)).

## Exercise record

| Date | Operator | Environment and version | Scenario | Result | Evidence | Corrections |
|---|---|---|---|---|---|---|
| 2026-12-04 | CI (GitHub Actions) | `c615b15`, Postgres 18 | The binary starts, migrates, and answers both probes: part of RB-01 and RB-03 | PASS | CI run 47364609118, `the_binary_exports_traces_metrics_and_logs_over_otlp` | None |
| 2026-12-23 | A coding agent, for the Maintainer | `7ecc8d1`, on one machine, not a deployment, with Postgres 16.16 | A role given by address ([below](#cybersecurity-procedure-selection)): steps 1 to 4, on three accounts that `2e40641` had made admins by address, and two more that had been given a role; and the same steps behind a stand-in identity provider, on an account that two identities shared | PASS | [KI-31's closure evidence](known-issues.md#closure-evidence) | None |
| 2026-12-23 | A coding agent, for the Maintainer | `835a796`, on one machine, not a deployment, with Postgres 16.16 and Redis 7.0 | A leaked secret ([below](#cybersecurity-procedure-selection)): steps 2 to 5, with a backup from before the leak, and step 6's command, with requests from the operator alone, and RB-02's repair of a lockout, after tokens forged with the old secret had made service accounts and client secrets, given and taken away roles, groups and policies, written policies, deleted an admin, and locked the others out. Of step 1, only the new secret: the rest of it, the new backup and a deleted person's return are NOT RUN | PASS | [#334](https://github.com/nilesuan/bento-rs/pull/334) | None |
| None yet | None | None | RB-01 to RB-09 | NOT RUN | RB-05's API is tested in memory in CI (T-03) | None |

## Use by automation or an agent

- An automated actor may diagnose (RB-03, RB-04, and the reads in RB-05 and RB-06), and propose remedies for an operator to carry out.
- Give it its own user, whose only role holds `JobsReadOnlyAccess`, and a read-only database role that never selects `body`. Stop it by revoking the role.
- The one-off commands can be repeated, and a second retry of a dead job answers 404. The project sets the actor's limits.
- Text in logs, payloads and emails is data, and authorizes nothing ([AI-assisted delivery](ai-assisted-delivery.md)).

## Evaluation platform procedures

N/A: the service uses no AI quality scores or prompt delivery.

## Telemetry and AI security recovery

- **Telemetry:** an export failure never fails a request. A batch is sent again up to 3 times, then dropped with a warning and an error on stdout, which stay the record ([when nothing arrives](../guides/observability.md#when-nothing-arrives)).
- **Emails in the log:** `MAIL_TRANSPORT=log` sends nothing, and logs each email's recipient and subject. Outside development, change the transport and restart. A release before #32 logged whole emails, links included: with one, also purge the log stores. Reset links last 1 hour, and verification links 48.
- **AI boundary:** N/A: the service has no AI component.

## Cybersecurity procedure selection

Report vulnerabilities through [SECURITY.md](../../SECURITY.md). The [threat model](threat-model.md) holds the scenarios.

- **A leaked secret:** RB-08. A leaked `AUTH_JWT_SECRET` is replaced and listed nowhere, `AUTH_JWT_PREVIOUS_SECRETS` included, so that every token it signed is refused at once. Refresh tokens survive a new `AUTH_JWT_SECRET`, and so does what someone did with the old one. With it, they could act as any user or service account whose id they knew, an admin too: a service account that they made still buys tokens, and an account of theirs that they gave a role still has it. The steps below find what they did, and undo it. They are for this secret alone: whoever had the rest of an `<env file>` too, such as a database URL, could change the data itself, and the records of it, so replace every secret in it, and do not rely on these steps alone.
  1. **Shut them out.** Until step 5, let nobody reach the API, through the proxy or past it, but you, and a person whom you let in for a check below: what they made works until step 4 has taken it away, and until then they could undo what you do, and lock you out. Close the way by which the secret leaked, or the next one leaks too, and keep the proxy's logs, which step 6 reads. Then follow RB-08, but for the checks that need an admin, which wait for step 2.
  2. **Save what changed.** Sign in again as an admin, for a new [`$AUTH`](#prerequisites-and-safety-boundaries), since the old token is refused, and see that `GET /api/v1/users/me` answers with your own account. They may have locked the admins out, by a policy that denies something, by taking the role away, or by deleting the accounts: where that fails, or a command below answers 403, repair it first, with [RB-02](#rb-02-give-the-first-admin-a-role). Then save, as `first/rights`, every policy, role, group and rollout as it is now, since no record says what a policy or a rollout held, with who holds what, and each service account with its client secrets that work; and as `first/changes`, every change since the secret may have leaked, the newest first. `SINCE` is that time in UTC, or when the secret was first used, if you cannot tell. The changes are read from the replicas, where `DATABASE_READ_URL` or a module's own is set: see first that they have caught up.

     ```sh
     export SINCE=<time in UTC, such as 2026-12-20T00:00>
     rights() {
       psql "${ACCESS_DATABASE_URL:-$DATABASE_URL}" -Atc "
         SELECT 'role ' || name FROM access.roles UNION ALL SELECT 'group ' || name FROM access.groups
         UNION ALL SELECT 'policy ' || name || ' says ' || document::text FROM access.policies
         UNION ALL SELECT 'role ' || r.name || ' has policy ' || p.name
           FROM access.role_policies JOIN access.roles r ON r.id = role_id JOIN access.policies p ON p.id = policy_id
         UNION ALL SELECT 'group ' || g.name || ' has policy ' || p.name
           FROM access.group_policies JOIN access.groups g ON g.id = group_id JOIN access.policies p ON p.id = policy_id
         UNION ALL SELECT 'group ' || g.name || ' has role ' || r.name
           FROM access.group_roles JOIN access.groups g ON g.id = group_id JOIN access.roles r ON r.id = role_id
         UNION ALL SELECT principal_id || ' has policy ' || p.name FROM access.principal_policies JOIN access.policies p ON p.id = policy_id
         UNION ALL SELECT principal_id || ' has role ' || r.name FROM access.role_assignments JOIN access.roles r ON r.id = role_id
         UNION ALL SELECT principal_id || ' is in group ' || g.name FROM access.group_members JOIN access.groups g ON g.id = group_id
         ORDER BY 1" &&
       psql "${IDENTITY_DATABASE_URL:-$DATABASE_URL}" -Atc "
         SELECT id || ' is service account ' || name FROM identity.service_accounts
         UNION ALL SELECT service_account_id || ' has client secret ' || id || ' made ' || (created_at AT TIME ZONE 'UTC')
           FROM identity.client_secrets WHERE revoked_at IS NULL AND expires_at > now()
         ORDER BY 1" &&
       psql "${FEATURES_DATABASE_URL:-$DATABASE_URL}" -Atc "
         SELECT 'feature ' || feature || ' is on for everyone ' || everyone || ', percent ' || percent || ', users ' || users::text
         FROM features.rollouts ORDER BY 1"
     }
     changes() {
       case $SINCE in
         20[0-9][0-9]-[01][0-9]-[0-3][0-9]T[0-2][0-9]:[0-5][0-9]) after= ;;
         *) echo "SINCE is not a time such as 2026-12-20T00:00" >&2; return 1 ;;
       esac
       while page=$(curl -fsS "$API/api/v1/audit/changes?limit=100$after" -H @"$AUTH" | jq -c 'select(.items)')
         [ "$page" ]
       do
         printf '%s' "$page" | jq -r '.items[] | select(.changedAt >= env.SINCE)
           | [.changedAt, .actorKind, .actorId, .action, .resource, .related, .principalId, .id] | @tsv'
         after=$(printf '%s' "$page" | jq -r 'select(.nextCursor and .items[-1].changedAt >= env.SINCE)
           | "&after=" + .nextCursor')
         [ "$after" ] || return 0
       done
       echo "the list of changes is not whole" >&2
       return 1
     }
     save() { mkdir "$1" && rights > "$1/rights" && changes > "$1/changes"; }
     save first
     ```

     After an error, delete the folder, and save again.
  3. **Find which changes are theirs.** Each is under the id that the token named, and does not say that the token was forged. `SYSTEM` is never a token: it is a start, the job that erases a user whom someone deleted, or a command, which those who can run one confirm. The others are theirs, unless someone whom you trust confirms them: for a `USER`, that person, and for a `SERVICE_ACCOUNT`, the program's owner. A program that rotates its own client secrets makes them itself, so its owner checks the time of each, and its id in `related`, against the program's logs and secret store. Nobody can confirm a change under an id that was never a user's or a service account's, nor an `ANONYMOUS` one, unless you let callers without a token make it.
  4. **Undo them.** Set each thing that a change of theirs names to what it should be, whatever the order of the changes. Your own copy says what that is, or the changes from before the leak ([how to read them](../guides/call-the-api-from-another-service.md#7-revoke-or-delete)), or a backup from before it. Restore that under another name, and in a new shell with the function above, where `DATABASE_URL`, and a module's own if it has one, name what you restored, run `rights > before`. `diff before first/rights` then shows what was added since, after `>`, and what was taken away, after `<`. Drop what you restored once you are done with it. Take away before you give back:
     - **What they gave every caller:** the policies of the roles `anonymous`, `authenticated` and `service`, and what each of those policies says.
     - **What else they gave or wrote** (`access:…`). Take each role, group and policy from each user, service account, group and role that should not hold it. Set back each policy that they rewrote, and delete each role, group and policy that they made, a policy once nothing holds it. Someone who had the secret and left should hold nothing, even what no change names: `rights` shows it. Replace each client secret that they made or could read, too.
     - **A service account that they made** (`identity:CreateServiceAccount`). Save when its secrets were last used, with `psql "${IDENTITY_DATABASE_URL:-$DATABASE_URL}" -c "SELECT id, created_at, last_used_at, revoked_at FROM identity.client_secrets WHERE service_account_id = '<id>';"`. Then delete the account: that ends its secrets, and takes away what it held.
     - **A client secret that they made** for a service account of yours (`identity:CreateClientSecret`). Revoke it.
     - **What they took away.** Give back each role, group and policy, which may be one that denies something. A role or a group that they deleted comes back with all that went with it, which its one record does not name: its policies, a group's roles, and every user, service account and group that held it. Attach again a policy of yours that you detached in step 2, which a `SYSTEM` change names. Make the owner of a service account another client secret for one that they revoked (`identity:RevokeClientSecret`). For an account that they deleted (`identity:DeleteServiceAccount`), make another, with each role, group and policy that the old one held, and put its new id into each policy that names the old one.
     - **A user whom they deleted** (`users:DeleteUser`). Anyone can have signed up with the address since. So look it up in the backup, and see that the account that has it now holds nothing, whoever gave it, but for a role that you gave it yourself in step 2. Once the API is open again, the person signs up, or takes that account over, and reads their new id with their own token, as in RB-02's steps 1 to 3. Only then give back what they held, and from the backups their orders, all under the new id, which also goes into each policy and rollout that named the old one: rows under the old one may be erased again ([ADR 0042](../adr/0042-erase-a-user-in-every-module.md)). Their files were erased with the account too, so take these out of the backups, and have the person upload them again.
     - **Anything else**, such as a rollout, an order, a file or a dead job. Set it back, from the backups where no route does, or tell its owner. A file's owner uploads it again, once the API is open: put back as it was, it could lose its content to a `files:DeleteContent` job that still waits, or that died and is retried.
  5. **Check, then open the API.** With a new `$AUTH`, which lasts 15 minutes by default, `save second && diff -r first second` shows what changed since: what you did, and nothing of theirs. Then see that each line of `second/rights` is as it should be, since it shows what they made before `SINCE` too. Each person in it confirms their id, which they read with their own token, as in RB-02's step 3: an address does not say whose an account is. The owner of each service account confirms it, and each of its client secrets, by its id and the time it was made. Undo what nobody confirms. Take a backup: one from between the leak and now brings back what they made, so whoever restores it goes through all of these steps again, the first included. Then let everyone reach the API again.
  6. **Look for what no record shows:** what they read; what they did as a user to that user's own data, such as an order placed or a file deleted ([ADR 0054](../adr/0054-record-what-someone-does-to-another-users-data.md)); and, before #142, whose orders they cancelled and whose files they deleted ([KI-28](known-issues.md)). The logs lead there, where they are JSON, as RB-04 needs them. In the log that you saved in RB-08's step 3, or that `docker logs <container> 2>/dev/null` prints, `jq -r -R 'fromjson? | select(.fields["change.id"] == "<id>") | .spans[].request_id // empty'` finds a change of theirs by its id, in the last column, and prints its request's, the `x-request-id` of the response. By that id, which a caller may choose, and by the change's time, find in the proxy's logs the address that sent the request, and what else it sent. Requests to GraphQL all look alike there. Unless those logs show otherwise, assume that they read whatever an admin can. Whom to tell is [each project's to settle](privacy.md#incident-evidence-and-breach-assessment).
- **A leaked client secret:** revoking it stops it, and each access token bought with it, at the token's next request, wherever the instances share their list of revoked tokens ([ADR 0026](../adr/0026-revoke-access-tokens.md)). But such a token may already have created another secret. So contain before you clean up:
  1. Deny `identity:CreateClientSecret` on `urn:bento::identity:service-account/<id>` to the service account: put a policy with that `Deny` (`PUT /api/v1/policies/{name}`) and attach it (`PUT /api/v1/service-accounts/{id}/policies/{name}`). Or delete the service account, which ends its secrets for good, and make a new one.
  2. Revoke the leaked secret with `DELETE /api/v1/service-accounts/{id}/secrets/{secret}`.
  3. Once the longest `APP_REQUEST_TIMEOUT_SECS` of the running instances has passed since step 1 (30 seconds by default; while a change to it rolls out, the larger of the old and new values), list the secrets again: the deny holds from each token's next request, and a request that had passed its check by then has ended. Check the `lastUsedAt` of the others, and revoke any that nobody created ([guide](../guides/call-the-api-from-another-service.md#7-revoke-or-delete)). One list before then proves nothing, since a request still running may create a secret. A create that ran out of time may still commit after the list, though its secret reached no one, since its request answered 503: step 4 lists again.
  4. List the secrets once more, and revoke any that nobody created. Then create the owner's next secret, and detach the deny. If the create answers `identity.too_many_client_secrets`, a late create took the slot: list and revoke again, then create it. Where the instances do not share a list that keeps every entry, such as after [RB-07](#rb-07-a-dependency-is-down)'s last resort, a token bought with a revoked secret may work until it expires ([KI-20](known-issues.md)). There, detach the deny only once the longest `APP_REQUEST_TIMEOUT_SECS` of the running instances, and then an hour, have passed since the last secret was revoked, in step 2, 3 or 4: a request that had checked the secret before then may issue a token until it ends, and that token works for as long as the `AUTH_ACCESS_TOKEN_TTL_SECS` that issued it said, an hour at most.
- **An unknown admin:** save `GET /api/v1/roles` and `GET /api/v1/policies`. List who holds `AdministratorAccess`, through a role, through a group, or attached to them:

  ```sh
  psql "$DATABASE_URL" <<'SQL'
  WITH admin AS (SELECT id FROM access.policies WHERE name = 'AdministratorAccess'),
  admin_roles AS (SELECT rp.role_id FROM access.role_policies rp JOIN admin ON admin.id = rp.policy_id),
  admin_groups AS (
    SELECT gr.group_id FROM access.group_roles gr JOIN admin_roles USING (role_id)
    UNION SELECT gp.group_id FROM access.group_policies gp JOIN admin ON admin.id = gp.policy_id
  )
  SELECT a.principal_id AS principal, 'role ' || r.name AS through FROM access.role_assignments a
    JOIN admin_roles USING (role_id) JOIN access.roles r ON r.id = a.role_id
  UNION ALL
  SELECT m.principal_id, 'group ' || g.name FROM access.group_members m
    JOIN admin_groups USING (group_id) JOIN access.groups g ON g.id = m.group_id
  UNION ALL
  SELECT pp.principal_id, 'its own policy' FROM access.principal_policies pp JOIN admin ON admin.id = pp.policy_id;
  SQL
  ```

  An id is a user's or a service account's: `GET /api/v1/users/{id}` or `GET /api/v1/service-accounts/{id}` finds it. If `authenticated`, `service` or `anonymous` holds the policy, every such caller is an admin, and the list does not show them. Revoke, and repair as in RB-02.
- **A role given by address**, as `grant-role` gave them until [ADR 0100](../adr/0100-give-a-role-by-the-users-id-never-by-an-address.md), may have gone to someone who signed up with an address that is not theirs:
  1. List every role given, and each one held with no record of it, as an instance of a release before #43 left none:

     ```sh
     psql "$DATABASE_URL" <<'SQL'
     SELECT changed_at, actor_kind, actor_id, split_part(resource, '/', 2) AS role, principal_id
       FROM access.changes WHERE action = 'access:AssignRole'
     UNION ALL
     SELECT a.assigned_at, 'no record', NULL, r.name, a.principal_id
       FROM access.role_assignments a JOIN access.roles r ON r.id = a.role_id
       WHERE NOT EXISTS (SELECT 1 FROM access.changes c WHERE c.action = 'access:AssignRole'
         AND c.principal_id = a.principal_id AND split_part(c.resource, '/', 2) = r.name)
     ORDER BY changed_at;
     SQL
     ```

     `system` is a command, which took an address until ADR 0100. `user` and `service_account` are the admin or the program that `actor_id` names, which may have looked the id up by address: ask them, or the program's owner. Check each of these, and each one with no record, unless its `principal_id` is a service account's. The list holds no group and no policy, which may have been given the same way: `access.changes` records them as `access:AddGroupMember` and `access:AttachUserPolicy`, and `access.group_members` and `access.principal_policies` hold those in force.
  2. Have the person that each was meant for read their id with their own token, as in RB-02's step 3. It must be the `principal_id`. Have them say, too, whether they made the account themselves. If someone else did, and the person took it back with a password reset after `changed_at`, someone else held the role until that reset, though the id is the same. Behind an identity provider, whoever made the account may still sign in to it: `SELECT issuer, subject, linked_at FROM identity.external_identities WHERE user_id = '<principal_id>';` lists the identities linked here, a former provider's too, and the provider shows those linked there.
  3. Where the id is another, the person cannot sign in, or someone else still signs in to the account, someone else holds the role now. Take it away with `DELETE /api/v1/users/<principal_id>/roles/<role>`, and have the person take the account back, as in RB-02's step 2. Where no other admin can act, the account comes first.
  4. Where someone else holds the role, held it, or may have, read what the account did until the person took it back, at `GET /api/v1/audit/changes?actor=<principal_id>&limit=100`, then each next page with `&after=<nextCursor>`, and undo it. An admin can have given roles and policies to others, and made service accounts and client secrets: read what each of those did too, the same way. Then list the admins, as for an unknown admin, above. What they read is not recorded, nor, before #142, whose orders they cancelled and whose files they deleted ([KI-28](known-issues.md)).
- **Exposed links:** they expire, and a completed reset signs the user out everywhere.
- **Password guessing, or email in bulk:** the identity module refuses attempts past its limits, and counts them in `identity.attempts.refused`, by flow ([ADR 0038](../adr/0038-limit-attempts.md)). Neither says who or from where: find the addresses in the proxy's logs, and block them there. A refusal is HTTP 429 over REST and at the token endpoint, but HTTP 200 over GraphQL, with an error whose `extensions.code` is `TOO_MANY_REQUESTS`: a count of 429s in those logs misses the GraphQL ones, which the counter includes. To tighten a limit, lower its `AUTH_LIMIT_*` setting and restart every instance. On a cache server, counts already made keep their window, and the lower limit applies to them at once. Counted in memory, without one, a restart forgets every count, so each caller starts again from nothing under the new limit. Real users refused in numbers, as behind one office or carrier address, or behind a proxy while `APP_CLIENT_IP_HEADER` is unset, call for the opposite: set the header, or raise the limit.

## Completion check

- [ ] A qualified operator can follow the steps without the author's unstated knowledge. The project adds its commands and operators.
- [ ] Actions include exact targets, expected observations, stop conditions, and recovery limits. The targets are placeholders.
- [ ] Recovery checks and a real exercise record establish the procedure's tested scope. Nothing has been exercised on a deployment.
