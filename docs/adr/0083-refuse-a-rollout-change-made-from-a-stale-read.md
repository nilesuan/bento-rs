# 0083. Refuse a rollout change made from a stale read, with the version its client read

- Status: accepted
- Date: 2026-12-22

## Context

`PUT /api/v1/features/{name}` and the `updateFeature` mutation replace a feature's whole rollout with what the request sends, whatever is stored. Two cases lose a change, and nobody sees it:

- Two admins edit what they read of one rollout. Both saves answer 200, and the second undoes the first.
- An admin reads a rollout while it names Ada, and Ada is deleted. Erasing her takes her out of every rollout at once, and again in the erasure's last pass, two minutes later with the default timeouts, if a save named her meanwhile ([ADR 0042](0042-erase-a-user-in-every-module.md)). The admin's save of what they read, after that pass, names her again for good: her id stays in a rollout, and behind an identity provider her next token makes the account again, with the same id.

[The conventions](../conventions.md#domain-modelling) already say that a change decided on what was read is saved only if the row still holds what was read, and that the use case then decides once more, from a new read, as `CancelOrder` does since #108. That covers what a use case reads itself. Here the client read the rollout, and the admin decided the change on it: no route took what a client had read.

Issue #205 weighed three options:

- **Do nothing**: the [data model](../product/data-model.md) says that the last write wins for rollouts.
- **An opaque `version`**, on each answer, which the API derives from `updated_at` to the microsecond, and an optional `expectedVersion` on a change, sent back unchanged.
- **`expectedUpdatedAt`**: no new output, but a client that turns `updatedAt` into a JavaScript `Date`, which holds milliseconds, and back, loses its microseconds, so that almost every save it made would be refused.

The second option was taken, as the issue recommends, since the maintainer had asked for each such choice to take the proposed option, with the issue's names: `version`, `expectedVersion`, and the codes `features.changed_concurrently` and `features.invalid_version`.

## Decision

- **Each answer about a feature carries its rollout's `version`**: `GET /api/v1/features`, `PUT /api/v1/features/{name}`, and `version` on GraphQL's `Feature`. It is null while the rollout was never set, so a change decided on such an answer has no version to send, and replaces whatever is set by the time it is saved: a first rollout is not checked, as #205 leaves it out.
- **A version is the time the rollout was set, to the microsecond**, as Postgres keeps it (`features_domain::RolloutVersion`). Its text is, for now, the microseconds since 1970 in decimal. Clients treat it as opaque: they send it back as they got it, and never read or build one, since a later release may derive it otherwise. It needs no migration. Every write of a rollout sets `updated_at`: an admin's, the erasure's (`FeatureStore::forget_user`), and an earlier release's, during a rollout or after a rollback. A revision number would need a new column, and an earlier release would write without raising it.
- **A change may carry `expectedVersion`**, a version that an answer gave. The use case authorizes, and checks the feature and the rollout, as before (rule 13). It then gives `FeatureStore::save` the time the version holds, and `save` writes only while the stored rollout was set at that time: in Postgres, `UPDATE … WHERE feature = $1 AND updated_at = $7` in place of the upsert, and in memory the same comparison under its lock. When the rollout was set again since, or was never set, it saves and records nothing, and the change fails with 409 `features.changed_concurrently`, `CONFLICT` over GraphQL.
- **Text that is not a version**, such as the rollout's `updatedAt`, fails with 422 `features.invalid_version`, `BAD_USER_INPUT` over GraphQL. The transports read it before the use case runs, as they read a page's cursor: only text written exactly as an answer writes a version is one. A version that no answer about the rollout gave, written so, fails with 409, as a stale one does, even one from before 4714 BC, the earliest time that Postgres holds: Postgres would refuse to compare with it, so `save` answers it first (`PgTimestamp::holds`).
- **The use case does not try again**, unlike `CancelOrder`. The client decided the change on what it read, so it reads the feature again and decides again, with an admin looking at what changed since.
- **A change without `expectedVersion` replaces the rollout, as before.** The input is optional, so that a client that does not send it keeps working ([ADR 0037](0037-what-the-api-promises-its-clients.md)).

## Consequences

- A client that sends the version it read no longer loses an admin's edit without a word, and no longer brings back the id of a user whom the erasure took out. A client that leaves it out still overwrites whatever is stored.
- Clients send `expectedVersion`, and select `version` over GraphQL, only once every instance takes them. An instance of an earlier release, during a rollout or after a rollback, refuses both: the field with 422 `request.invalid_body`, since the rollout's body refuses unknown fields, and over GraphQL as an unknown field ([ADR 0037](0037-what-the-api-promises-its-clients.md)). Before a rollback, clients stop sending and selecting them.
- A version holds a microsecond. Two writes of a rollout set at the same microsecond would share one, and a change decided on the first would then overwrite the second. With the system clock, that takes two writes that read the clock in the same microsecond: two at once, on one instance or on two, such as an admin's change and the erasure of a user whom the rollout names, or two in turn on instances whose clocks disagree by exactly the time between them.
- The check and the write are one statement, so of two changes decided on one read, one is saved: in Postgres the second waits for the first's lock on the row, then finds it set at another time. A contract check saves eight at once against each adapter.
- `FeatureStore::save` takes the time that was read, and `UpdateFeatureInput` takes `expected_updated_at`. A project's own adapter of the port, or its own caller of either, changes with them ([rule 12](../../AGENTS.md#rules)).
- The command that #93 proposes, `bento set-rollout`, may leave the version out: it would set the rollout as the system, whatever is stored.
