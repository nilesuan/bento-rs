# 0122. Let servers start at the same moment: read a built-in again when another server wrote it first

- Status: accepted
- Date: 2026-12-23
- Amends [0040](0040-leave-a-newer-releases-jobs-and-built-ins.md)
- Amended by [0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md): what a start had made, and finds gone, it does not make as if it were new: a policy comes back attached to nothing, and a role does not come back

## Context

At each start but `migrate`, `InstallBuiltIns` reads each built-in role and policy, and creates the ones that are missing. Servers that start at the same moment read before any of them has written, so each creates the same ones. A built-in's id comes from its name ([ADR 0028](0028-uuid-primary-keys.md)), so that they agree on it, but the first to write took it, and the others stopped with "duplicate key value violates unique constraint", `policies_pkey` or `roles_pkey`. The store turned a role's conflict into an update only when Postgres met it on the name, and a policy's never.

So on a new database one server came up, and the others came up only once something started them again (#320). In 8 tries with three servers each, 16 of the 24 stopped, and the Kubernetes example of [run the image](../guides/run-the-image.md#3-run-it-in-kubernetes) runs two. An upgrade that adds a built-in did the same, and so did two releases that started at once, where [ADR 0040](0040-leave-a-newer-releases-jobs-and-built-ins.md) also had the older one stop when the newer one wrote first.

The other writes of a start did not look at what had happened since its reads either, which matters once a release retires a built-in. It brought a role or a policy in step with an upsert, which created it again when another server had retired it, or an admin had deleted it, since: a policy without its attachments. A retirement deleted a policy's attachments first and the policy last, by its name, so an attachment that was made in between stopped the start, and a policy that an admin had made under that name was deleted.

Alternatives:

- **Leave it to the platform to start them again.** Every server comes up in the end. But a rollout's rule is to stop when a new instance exits ([RB-01](../product/runbook.md#rb-01-deploy-a-new-version-and-apply-migrations)), and a first deployment that crashes looks like a broken one.
- **Take turns, under a lock, as migrations do.** A session lock takes a connection of its own for as long as the install lasts, and a wait that needs a limit, since a server that hangs while it holds the lock holds up every other. No earlier release takes it, so a start beside one would still stop.
- **Run the whole install again when a write is refused.** One lost race among some twenty writes would repeat all the reads, and no small limit on the tries would be right for every number of built-ins.
- **Turn the duplicate key into an update, for policies too.** Each server would write and record what another had just created. And the name may be one that an admin took in between, which must stop the start, not be written over.
- **Attach later what a new role lacks.** Of two releases that start at once, the older one attaches a policy that it creates only to the roles that it knows, so a role that is new in the later one can stay without it. The later server could attach it once it finds both. This was built, and taken out: what is attached does not tell a policy that the role never got from one that an admin has detached since, so a start could give back what an admin had just taken away. Only the records of changes could tell, and nothing decides on those.
- **Create all that is missing in one transaction.** It would close that gap as well, since each release would leave all that it ships, or nothing. But it takes one port over roles and policies, and one order of writes for every release, or two servers wait for each other. A start of two releases at once on a new database is too rare for that.

## Decision

- **Each write of a start holds only while what it read does.** It uses writes of its own, and leaves `save`, the upsert, to admins:
  - `install` only creates. It is refused when the name or the id is taken. In Postgres it inserts `ON CONFLICT DO NOTHING`, and names no index, so that a conflict on either counts. Such an insert waits, as a plain one does, for another transaction that is creating the row: it inserts nothing if that one commits, and goes on if it does not.
  - `sync` only changes what is still built in, and what no later revision wrote: it brings it in step, or makes a retired role an ordinary one. It is an update, so it brings nothing back, and is refused when there is no such row.
  - `retire`, for policies, only deletes the same, and otherwise does nothing. In Postgres it locks the policy before it deletes the attachments, so that one that is being made is waited for, and goes too.

  A write that is refused fails with `access.changed_concurrently`, and changes and records nothing. The contract checks all of this in both stores.
- **A start whose write is refused reads that role or policy again, and decides again** (`settle`), as [the conventions](../conventions.md#domain-modelling) have use cases do. It finds what the other server or an admin made of it, and leaves it, brings it in step, creates it, or stops at an admin's, as if that had been there from the start. A role whose policy has gone just before it is created with it (`access.unknown_policy`) is decided on again too. So an older release that a newer one overtakes no longer stops, as ADR 0040 had it: it reads the newer revision, and leaves it.
- **It tries up to five times for each.** Three do, however many servers start: one creates it first, one of a later release then brings it in step, and what that one wrote is left. A later release that retires the policy in between takes two more, and would have to do so to one start twice to stop it. A row with another name that holds the built-in's id, which only SQL can bring about, refuses every try: the start then stops, and says so.
- **A policy is attached only as it, or the role, is created**, as before. What an admin detaches stays detached, also while a server starts.
- **A start warns of each policy that a role which it created lacks**, once it is done, and attaches nothing. It leaves out a policy that a later release has written or retired since, as that release may have taken it from the role.

## Consequences

- The servers of a first deployment, and of an upgrade that adds built-ins, all come up, and each built-in is created, attached and recorded once. What servers of one release bring in step at the same moment, each may still write and record, with the same content.
- When servers of two releases start at the same moment on a database that lacks a policy both ship, such as a new one, a role that only the later one ships can still stay without that policy: the older server creates it, and attaches it to the roles that it knows. That is likelier than before, since the older server no longer stops first: with two servers of each release, 30 of 48 tries left such a role without a policy, where 12 of 60 did. The role then allows less than it should, or more, if the policy denies something. The server that created the role warns of it, and names the policy, for `bento attach-policy` to attach. Starting one instance of the later release first avoids it.
- With servers of three releases at once, that warning can be missing, where the latest one has written the policy since, or wrong, where the latest one takes the policy from that role just after.
- The same gap can come of a later server that is killed, or stops on an error, once it has created its roles, when an older one then creates the policy. Nothing warns of that.
- Where the two releases attach a policy that both ship to other roles that both know, it stays attached as the older one has it, if that one created it: as after an upgrade, which attaches and detaches nothing that was there.
- A server that hangs in the transaction that creates a built-in holds up the others that create it, as before: nothing limits that wait by default. It is one transaction, not a whole install.
- An earlier release still stops when another server writes first, and comes up when it is started again.
- An admin's role or policy under a built-in name still stops the start, now also when it is made during the start. One case stays as it was. Where a later release has retired a built-in, an admin can put a role or a policy of their own in its place, just after an older release's start has read it. A start attaches by name, so a policy that it then creates goes to the admin's role, and a role that it creates gets the admin's policy. The start stops at theirs when it next reads that name, or else the older release's next start does: the later one leaves what is an admin's alone, and says nothing. If the admin only deletes such a role, the older release's start can stop with `access.unknown_role`, and creates the role again when it is started again (it does not, since [0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md): it goes on without the role, and says so in the log).
- A rollout that retires a built-in policy still needs older starts blocked, and its attachments left alone, as ADR 0040 says, since an older start may create the policy again. But neither release stops at what the other does.
- An adapter of these two ports that a project wrote itself gets a `sync`, refuses in it and in `install` what the contract shows, and takes the revision in `retire`.
