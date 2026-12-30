# 0040. Leave what a newer release queued or wrote: pass jobs over, and record which revision wrote each built-in

- Status: accepted
- Date: 2026-12-06
- Amends [0019](0019-background-jobs.md), [0020](0020-jobs-on-sqs.md) and [0032](0032-retire-built-ins-by-name.md)
- Amended by [0103](0103-send-email-through-jobs.md): a worker whose handler puts its job off gives the job back through `JobQueue::pass_over` too, with no `since`, which forgets an earlier pass-over as `retry` does
- Amended by [0122](0122-read-a-built-in-again-when-another-server-wrote-it-first.md): an older build whose write of a built-in is refused reads it again and leaves it, rather than stopping, and `install` only creates
- Amended by [0134](0134-plug-modules-in-through-one-trait.md): each module numbers the revisions of its own built-in policies, in its `MODULE_ACCESS`, in place of `BUILT_INS_REVISION`, and the built-in roles go by the access module's
- Amended by [0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md): an older build that writes a policy again which a newer one retired attaches it to nothing, and an operator attaches it with `bento attach-policy`

## Context

During a rollout, instances of two releases share the databases and the job queue. After a rollback, the older release runs alone against what the newer one left. [ADR 0032](0032-retire-built-ins-by-name.md) stopped an older build from demoting or deleting the built-ins it does not know. Two hazards remained ([KI-14](../product/known-issues.md)):

- **Jobs.** `ClaimJobs` kept a job of a kind its catalog does not hold as a dead job at once: "no module declares the job kind … any more". A job that a newer release queued died on the first older worker to claim it.
- **Built-ins.** At each start but `migrate`, `InstallBuiltIns` wrote its own version of every built-in role and policy it ships. An older instance that started after a newer one put back the older documents, and callers had the older permissions until a newer instance started again. Two instances of different releases that restarted in turn undid each other's.

The workaround was a rule for the operator: never start an older instance once a newer one has started. Nothing enforced it, and a platform that restarts a crashed instance during a rollout breaks it.

What constrains a fix:

- **Brokers deliver whatever is next.** SQS and RabbitMQ cannot hand a worker only the kinds it knows ([ADR 0020](0020-jobs-on-sqs.md), [0021](0021-jobs-on-rabbitmq.md)), and a message cannot change once sent.
- **Every queue behaves the same** ([rule 12](../../AGENTS.md#rules)), and so the port promises only what all of them keep.
- **A kind that no running release knows** must still reach admins, rather than circle in the queue unseen.
- **Migrations only add**, and the running release must keep working with them.
- **The crate's version does not order builds.** It stays 0.1.0 while `main` moves, and a project may never raise it. Two builds of one version may ship different built-ins.

### Alternatives for jobs

- **Claim only the kinds a worker knows.** Natural for Postgres, impossible for SQS and RabbitMQ. A kind that no release knows would then wait in Postgres forever, unseen, so a second path would have to find it. And each claim would read past every due job of another kind, in the index on `run_at`, once a second on each older worker: a backlog of those after a rollback would make every claim slow.
- **Retire kinds by name**, as [ADR 0032](0032-retire-built-ins-by-name.md) retires built-ins. An older build cannot name the kinds that come after it, so it would still need to leave them.
- **Give the message back with the broker's own means**: SQS's `ChangeMessageVisibility`, RabbitMQ's reject. Each counts as a receive, and so costs the job a try, and RabbitMQ cannot delay a message it has back. Nor can either record since when the job has waited.
- **Leave such jobs for ever.** A kind that a release dropped, or that only a release rolled back knew, would go round the queue with nobody to see it.
- **Count the time from `enqueued_at`.** A job queued to run later, or one that an admin retried, would die the first time an older worker met it.

### Alternatives for the built-ins

- **The crate's version, or a release tag.** The same for every build between two releases, so two builds of `main` would still undo each other's.
- **The build's time, or its commit.** A build's time orders builds, not code: rebuilding an old commit makes it the newest. Commits do not order without the history, which the binary does not have, and branches do not order at all.
- **A hash of the built-ins.** It tells two builds apart, but not which is newer.
- **A revision for each built-in.** Finer: an older build would skip only what changed. But every policy declaration in every module, and every role, would need one, and the check one each. One number for all costs only that each new revision records itself on every built-in, a handful of rows.
- **Keep the rule for operators.** It depends on a platform that never restarts an old instance by itself.

[ADR 0032](0032-retire-built-ins-by-name.md) set aside recording which release installed the built-ins, since no version ordered builds. This decision makes one, for the built-ins alone, and a check that keeps it moving with them.

## Decision

### An older worker passes a newer kind's job over

- **The port gains `JobQueue::pass_over(job, run_at, since)`.** It gives the job back untried, due again at `run_at`: the claim does not count as a try, the job keeps the error of its last try, and it records `since`, when a worker first passed it over, which the next claim reads back (`QueuedJob::passed_over_at`). `retry` forgets it, since a worker that knows the kind has tried the job. A try that never ends, as when its worker stops, does not: the day still counts from the first pass-over, and the dead job's tries show the try. A late worker's pass-over changes nothing, or at most has the job run once more, as a late `retry` does.
  - **Postgres** takes back the claim's try (`attempts - 1`) and keeps `since` in a new nullable column, `jobs.jobs.passed_over_at`. A release that does not know the column leaves it as it is.
  - **SQS and RabbitMQ** send the job again, with the tries before this claim and `passedOverAt` in the body, then delete or acknowledge the message it came in, as `retry` does. The broker counts the new message from nothing. A release that does not know the field ignores it.
  - **The contract** checks that a job passed over is due again at its time, untried, with its last error and `since`; that `retry` forgets `since`; and that a late pass-over loses nothing, against memory, Postgres, SQS and RabbitMQ.
- **`ClaimJobs` passes over a job of a kind its catalog does not hold**, rather than killing it. The job is due again after as long as workers have passed it over, from 15 seconds to 5 minutes (`pass_over_delay`): a worker that knows the kind finds it soon during a rollout, and one that waits for a newer release costs a claim every 5 minutes. The first pass-over logs a WARN.
- **After a day of that** (`UNKNOWN_KIND_PATIENCE`), the next worker to meet the job keeps it as a dead job, untried: "for 24 hours, workers that do not know the job kind … passed it over: retry it once one that knows the kind runs". A day outlasts a rollout, and a rollback until the newer release runs again. An admin who rolled back for longer retries the job then, within `JOBS_DEAD_RETENTION_DAYS` of its death, after which it is deleted ([ADR 0039](0039-delete-rows-past-their-retention-period.md)).
- **Jobs passed over do not crowd out the others.** While a claim finds only jobs that it sets aside, `ClaimJobs` claims again, up to 10 times, so that an older worker moves a backlog of unknown kinds out of the way instead of taking a handful a second. The first claim that holds a job to run is the last: a later one would make that job wait, and could claim it again once its lease ran out.

### An older build leaves the built-ins that a newer one wrote

- **The built-ins of a build are one revision of them**, `BUILT_INS_REVISION` in `server/src/modules.rs`, which `catalog()` passes on (`Catalog::at_revision`). The pull request that changes a built-in role or policy, its name, description, document or roles, raises it by one.
- **A check enforces it.** `server/built-ins.json` holds the built-in roles and policies, with each document as it is stored, and the revision. The test `built_ins` fails when they differ from the code, and, with `UPDATE_SNAPSHOTS=1`, writes the file only if the revision went up, so built-ins that change under the same revision do not pass, unless the file is edited by hand to match them. Nothing but review catches that edit: the file is never edited by hand ([server/AGENTS.md](../../server/AGENTS.md)), and each change to a built-in shows in it, next to the revision.
- **A revision is fixed once it is on `main`**, from which releases are built, as a migration is ([ADR 0027](0027-merged-means-on-the-default-branch.md)). Builds of two unmerged branches may share one with different built-ins: a database that ran both gets whichever started last, until a build of `main` starts.
- **Each built-in records the revision that last wrote it**, in a new nullable column, `built_in_revision`, of `access.roles` and `access.policies`. Null means written before revisions were recorded, or made by an admin, and counts as older than any.
- **A build brings a built-in in step only when the revision it records is not later than its own.** It creates what is missing, updates what changed, and records its revision on what it ships unchanged, so that an older build that starts afterwards leaves it too.
- **What a later revision wrote, a build leaves as it is**, and logs a WARN that names it (`InstalledBuiltIns::newer`): a document or a description, a role that a later revision retired, which it would otherwise refuse as an admin's role under a built-in name, and a policy that it retires but a later revision wrote.
- **The store refuses to overwrite a later revision's write.** `PolicyRepository::save` and `RoleRepository::save`, and so `install` for a role, fail with `access.changed_concurrently` when the stored one records a later revision. Two builds that read before either writes cannot undo the newer one's: the older one stops at start, and when it starts again, it reads the newer revision and leaves it.

## Consequences

- **Two releases that both have this can run at once**, in either order, and an older one can run after a newer one: neither kills the other's jobs, and neither puts back its own built-ins, except a built-in policy that the newer one retired, as below. The operator no longer needs to keep older instances from starting, except during a rollout that retires a built-in policy: then the [rollout](../product/runbook.md#rb-01-deploy-a-new-version-and-apply-migrations) still blocks older starts and restarts, and the [attachment freeze](../product/build-and-deployment.md#where-a-policy-is-attached) holds, until every instance runs the newer release.
- **Builds from before this change still behave as before.** They kill a newer kind's jobs, and overwrite the built-ins without reading or writing the revision, which stays as the newer build wrote it, so that build restores its version at its next start. Only releases that both have this change are safe to run together, or to roll back between.
- **A rollback no longer withdraws a change to a built-in.** Callers keep what the newer release's built-ins allow until a release with a later revision changes them. To withdraw a grant at once, detach the policy wherever it is attached: from each role with `bento detach-policy <role> <policy>`, which detaches it from that role only, and from each group, user and service account that an admin attached it to, through the API ([where a policy is attached](../product/build-and-deployment.md#where-a-policy-is-attached)). Built-ins attach their policies to roles only. The older build's code ignores statements about actions it does not have.
- **An older build recreates a built-in policy that a newer one retired**, since deleting it left nothing to record a revision on, and attaches it to its own roles only (to nothing, since [0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md)): the attachments that admins had made, which the retirement removed, come back only if an admin makes them again. The newer build retires it again when it next starts.
- **A job of a new kind runs later during a rollout** each time an older worker meets it first: from 15 seconds to 5 minutes each time, the longer the more often. A kind that no running release knows dies between a day and a day and 5 minutes after a worker first passed it over, instead of at once. Removing a kind leaves its jobs to the older workers while they run, if one of them claims each job before newer workers have passed it over for a day: one can die while older workers still run, and one due only after the last of them stops dies about a day after it is due.
- **Each pass-over is a write**: an update in Postgres, a send and a delete in SQS or RabbitMQ, at most every 5 minutes for each job. On SQS each is billed.
- **A built-in's change takes one more step**: raising the revision. The test says so, and how.
- **Two migrations, each adding nullable columns** with a lock timeout. The running release keeps working, since it names the columns it reads and writes.
