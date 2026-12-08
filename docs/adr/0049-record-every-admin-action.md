# 0049. Record every admin action, in the module that does it

- Status: accepted
- Date: 2026-12-07
- Amends [0041](0041-record-changes-to-who-may-do-what.md) and [0047](0047-one-list-of-every-modules-changes.md)
- Amended by [0051](0051-record-a-retry-with-the-forgetting-of-its-dead-job.md): a dead job's retry is recorded with the forgetting of the dead job, once the job is queued again, so a retry whose dead job cannot then be forgotten has no record
- Amended by [0054](0054-record-what-someone-does-to-another-users-data.md): an action that users take on their own data, such as a rename, is recorded when someone else takes it on theirs; what users do to their own data is not
- Related: [0046](0046-refuse-edits-to-records-of-changes.md)

## Context

[ADR 0041](0041-record-changes-to-who-may-do-what.md) records each change to who may do what: access's writes to policies, roles, groups and what principals hold, and identity's to service accounts and their secrets. Admins do more than that, and only the logs say who did:

- they delete a user (`users:DeleteUser`);
- they set who a feature is on for (`features:UpdateFeature`). A rollout keeps who set it last, and nothing before;
- they retry or delete a dead job (`jobs:RetryDeadJob`, `jobs:DeleteDeadJob`).

On 2026-12-07 the maintainer asked for audit logs for admins that cannot be changed. They chose to record every admin action, these four included, and to read them all in one list ([ADR 0047](0047-one-list-of-every-modules-changes.md)).

## Decision

- **Each module records its admin actions as access does** (ADR 0041). The record is a `kernel::Change`, saved in the write's own transaction, in a `<module>.changes` table in the module's schema. Every such table has the same columns, and `platform::database::record_change` and `list_changes` write and read it. The migration that creates the table gives it the trigger that refuses edits, enabled `ALWAYS` ([ADR 0046](0046-refuse-edits-to-records-of-changes.md)). The module's `tests/postgres.rs` runs `platform::testing::changes_refuse_edits` on it.
- **A record says who acted, the action, and the resource, as the use case named them to the authorizer, and when.** Its principal is the user the action concerns, such as the user an admin deletes. A rollout concerns no one in particular, so its record names none.
- **Every action that succeeds is recorded.** Setting a rollout to what it was still changes who set it, and when.
- **What an erasure changes is not recorded again.** The record of a deletion says who deleted the user. Access records what the erasure took away from who may do what (ADR 0041). Taking the user out of rollouts records nothing more.
- **These modules have no list of their own.** Admins read their records in the one list. Each module offers them from `change_records()`, which `server` adds to the audit module's sources. A project that must let someone read one module's records alone gives that module a list, as access and identity have. Their records name no list of their own (`own_list`), so `audit:ListChanges` alone guards them in the one list. A module that gives itself a list names it there, so that a deny of that list holds in the one list too.
- **One module at a time.** Features records from #79. Users and jobs follow, each in a pull request of its own.

## Consequences

- Each admin action is in the one list, with who did it and when, once its module records it. An action that an instance of an earlier release takes, during a rollout or after a rollback, has no record, as with ADR 0041's records.
- A rollout's history is kept: each setting, by whom and when. The rollout it set is not in the record. The log line `feature rollout set` says whether it is on for everyone, its share, and how many users it names, but omits their IDs. The log cannot distinguish different sets of the same size or recover a replaced user list.
- A recorded write takes a transaction, and one more insert.
- Records are kept for good, as access's are: an admin's id stays in them after the admin's account is deleted.
