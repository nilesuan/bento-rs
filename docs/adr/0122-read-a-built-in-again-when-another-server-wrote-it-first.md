# 0122. Let servers start at the same moment: read a built-in again when another server wrote it first

- Status: accepted
- Date: 2026-12-23
- Amends [0040](0040-leave-a-newer-releases-jobs-and-built-ins.md)

## Context

At each start but `migrate`, `InstallBuiltIns` reads each built-in role and policy, and creates the ones that are missing. Servers that start at the same moment read before any of them has written, so each creates the same ones. A built-in's id comes from its name ([ADR 0028](0028-uuid-primary-keys.md)), so that they agree on it, but the first to write took it, and the others stopped with "duplicate key value violates unique constraint", `policies_pkey` or `roles_pkey`. The store turned a role's conflict into an update only when Postgres met it on the name, and a policy's never.

So on a new database one server came up, and the others came up only once something started them again (#320). In 8 tries with three servers each, 16 of the 24 stopped, and the Kubernetes example of [run the image](../guides/run-the-image.md#3-run-it-in-kubernetes) runs two. An upgrade that adds a built-in did the same, and so did two releases that started at once, where [ADR 0040](0040-leave-a-newer-releases-jobs-and-built-ins.md) also had the older one stop when the newer one wrote first.

Alternatives:

- **Leave it to the platform to start them again.** Every server comes up in the end. But a rollout's rule is to stop when a new instance exits ([RB-01](../product/runbook.md#rb-01-deploy-a-new-version-and-apply-migrations)), and a first deployment that crashes looks like a broken one.
- **Take turns, under a lock, as migrations do.** A session lock takes a connection of its own for as long as the install lasts, and a wait that needs a limit, since a server that hangs while it holds the lock holds up every other. No earlier release takes it, so a start beside one would still stop.
- **Run the whole install again when a write is refused.** One lost race among some twenty writes would repeat all the reads, and no small limit on the tries would be right for every number of built-ins.
- **Turn the duplicate key into an update, for policies too.** Each server would write and record what another had just created. And the name may be one that an admin took in between, which must stop the start, not be written over.
- **Attach later what a new role lacks.** Of two releases that start at once, the older one attaches a policy that it creates only to the roles that it knows, so a role that is new in the later one can stay without it. The later server could attach it once it finds both. This was built, and taken out: what is attached does not tell a policy that the role never got from one that an admin has detached since, so a start could give back what an admin had just taken away. Only the records of changes could tell, and nothing decides on those.
- **Create all that is missing in one transaction.** It would close that gap as well, since each release would leave all that it ships, or nothing. But it takes one port over roles and policies, and one order of writes for every release, or two servers wait for each other. A start of two releases at once on a new database is too rare for that.

## Decision

- **An install only creates.** `PolicyRepository::install` and `RoleRepository::install` fail with `access.changed_concurrently`, and change and record nothing, when the name or the id is taken. In Postgres they insert `ON CONFLICT DO NOTHING`, and name no index, so that a conflict on either counts. Such an insert waits, as a plain one does, for another transaction that is creating the row: it inserts nothing if that one commits, and goes on if it does not. The in-memory store looks for both, and the contract checks both stores.
- **A start whose write is refused reads that role or policy again, and decides again** (`settle`), as [the conventions](../conventions.md#domain-modelling) have use cases do. It finds what the other server wrote, and leaves it, brings it in step, or stops at an admin's, as if that had been there from the start. This holds for each write of a role or a policy that ships, and of a role that is retired. So an older release that a newer one overtakes no longer stops, as ADR 0040 had it: it reads the newer revision, and leaves it.
- **It tries up to five times for each.** Servers of one release need two, and each more release that starts at the same moment may take one more. A row with another name that holds the built-in's id, which only SQL can bring about, refuses every try: the start then stops, and says so.
- **A policy is attached only as it, or the role, is created**, as before. What an admin detaches stays detached, also while a server starts.

## Consequences

- The servers of a first deployment, and of an upgrade that adds built-ins, all come up, and each built-in is created, attached and recorded once. What servers of one release bring in step at the same moment, each may still write and record, with the same content.
- When servers of two releases start at the same moment on a database that lacks a policy both ship, such as a new one, a role that only the later one ships can still stay without that policy: the older server creates it, and attaches it to the roles that it knows. That is likelier than before, since the older server no longer stops first: with two servers of each release, 18 of 24 tries left such a role without a policy, where 8 of 24 did. The role then allows less than it should, until `bento attach-policy` attaches the policy. Starting one instance of the later release first avoids it.
- An earlier release still stops when another server writes first, and comes up when it is started again.
- An admin's role or policy under a built-in name still stops the start, now also when it is made during the start.
- A rollout that retires a built-in policy still needs older starts blocked, as ADR 0040 says. An older start may create the policy again, or stop with `access.unknown_policy` when the policy goes just as the start creates a role with it.
- An adapter of these two ports that a project wrote itself refuses a taken name or id in the same way. The contract shows one that does not.
