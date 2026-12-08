# 0052. Record an account that the erasure job deletes as the deletion of whoever asked for it

- Status: accepted
- Date: 2026-12-08
- Amends [0042](0042-erase-a-user-in-every-module.md)
- Related: [0049](0049-record-every-admin-action.md)

## Context

[ADR 0049](0049-record-every-admin-action.md) records each admin action with who did it. Deleting a user (`users:DeleteUser`) saves its record with the account's deletion, in that transaction.

The request (`DeleteUser`) queues the `users:EraseUserData` job before it deletes the account, so that a failure leaves either nothing done or a job that finishes the work ([ADR 0042](0042-erase-a-user-in-every-module.md)). Each pass of the job deletes the account too, if it is there:

- when the request failed once the job was queued;
- when a worker ran the job before the request deleted the account;
- behind an identity provider, when a token that was still good made the account again, with the same id, before a pass ran.

The job acts for no request, so it recorded each of those deletions as the system's, and the one list showed the system where an admin had deleted the user. On 2026-12-08 the maintainer chose to record the admin instead.

The alternatives:

- **Record the system, and say so in a known issue.** The record would not say who deleted the user, which is what it is for.
- **Give the account's step a port of its own, which takes who deleted the user**, in place of `UserEraser`. `server` bounds each step of the job through `UserEraser`, and would need a second wrapper for this one.

## Decision

- **The job carries who deleted the user.** `DeleteUser` puts the caller in the job's payload, as the kind and id that a record of changes stores (`deletedBy`), beside the user's id, their address and the time. The last pass carries it on.
- **`kernel::ErasedUser` names them** (`deleted_by`). So the account's step, which `EraseUserData` takes through `UserEraser` as it takes every module's eraser, records the account's deletion as theirs. The other erasers ignore it: they still need only the id, the address and `until`.
- **A job that names no one records the deletion as the system's**, as before. That is a job that an earlier release queued, as during the rollout, or one whose kind and id make no author.
- **What the erasure takes away elsewhere is still the system's.** Access records its part as the system's (ADR 0049).

## Consequences

- The record of a deletion names whoever asked for it, whichever of the request and the job deletes the account. Its time is when the account went.
- An account that a token made again, and a later pass deletes, gets a record of its own, which names whoever asked for the erasure too.
- The job's payload, which admins read in a dead job, holds the admin's id, as well as the user's id and address.
- Every eraser gets `deleted_by`, and only the account's step uses it.
- An erasure that an earlier release queued is still recorded as the system's, if its job is the one that deletes the account.
