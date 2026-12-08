# 0054. Record what someone does to another user's data

- Status: accepted
- Date: 2026-12-08
- Amends [0049](0049-record-every-admin-action.md)
- Related: [0041](0041-record-changes-to-who-may-do-what.md), [0042](0042-erase-a-user-in-every-module.md), [0047](0047-one-list-of-every-modules-changes.md)

## Context

[ADR 0049](0049-record-every-admin-action.md) records every admin action. It names four: deleting a user, setting a feature's rollout, and retrying or deleting a dead job. Out of the box only admins may take them, and each one that succeeds is recorded.

Other actions change one user's data, and policies let users take them on their own: cancelling an order (`orders:CancelOrder`), deleting a file (`files:DeleteFile`), and, in the guide to adding a use case, renaming a user (`users:UpdateUser`). Admins may take them on anyone's, through `AdministratorAccess`. ADR 0049 did not say whether those are admin actions, and nothing records them.

On 2026-12-08 the maintainer decided that an admin's rename of another user is recorded. Two ways to do that were ruled out:

- **Record every rename.** The tables of records would grow with users' own requests, and [ADR 0041](0041-record-changes-to-who-may-do-what.md) keeps records for good because they do not. A user's own renames would also stay in them, with their id, after their data is erased ([ADR 0042](0042-erase-a-user-in-every-module.md)).
- **Record only an admin's rename.** Telling an admin from anyone else means checking the caller's roles in code, which rule 13 forbids: policies decide who may do what.

## Decision

- **A change to a user's data is recorded when someone else makes it.** A use case whose action changes one user's data, and that policies let users take on their own, records it as ADR 0049 does when the caller is not that user: `!actor.is(user)`. What users do to their own data is not recorded.
- **This is not a role check.** Policies still decide who may take the action. This decides only whether it is recorded, by whose data it is. An admin's rename of another user is recorded, and so is one by anyone else whom a policy lets rename others, such as a service account.
- **The record is ADR 0049's.** It holds who acted, the action and resource as the use case named them to the authorizer, the time, and, as its principal, the user whose data it is. It is saved in the write's own transaction, in the module's `<module>.changes`, and admins read it in the one list ([ADR 0047](0047-one-list-of-every-modules-changes.md)). An action that fails records nothing, such as a rename of a user who is gone. One that succeeds is recorded even when it changes nothing, such as a rename to the same name, as ADR 0049 records a rollout set to what it was.
- **ADR 0049's four actions are still recorded every time**, whoever takes them. Out of the box only admins may.
- **The guide shows it.** In [Add a use case](../guides/add-a-use-case.md), renaming a user records the rename of someone else.

## Consequences

- In a project that follows the guide, an admin's rename of another user is in the one list, with who did it and when.
- The tables of records still do not grow with users' own requests. Only renames of someone else add to them: by admins, and by anyone else a policy allows.
- A use case that records this way takes a `Clock`, for the record's time. Its port's write method takes the record as an `Option<&Change>`, since a user's own change has none.
- Orders and files do not record yet. Until they do, an admin's cancellation of someone's order, or deletion of someone's file, has no record.
