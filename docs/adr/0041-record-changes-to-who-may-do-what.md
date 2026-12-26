# 0041. Record each change to who may do what, with its author, in the module's schema and the change's transaction

- Status: accepted
- Date: 2026-12-06
- Amended by [0046](0046-refuse-edits-to-records-of-changes.md): the database refuses to update, delete or truncate a record of changes
- Amended by [0047](0047-one-list-of-every-modules-changes.md): admins also read every module's records in one list, `GET /api/v1/audit/changes`
- Amended by [0049](0049-record-every-admin-action.md): every other admin action is recorded too, in the module that does it
- Amended by [0165](0165-let-people-connect-apps-on-a-page-of-this-server.md): connecting an app to one's account, and disconnecting it, are recorded: `identity:ConnectApp` and `identity:DisconnectApp`, on the connection, with its person as the `principal`; the record names no app
- Related: [0009](0009-access-module.md), [0024](0024-groups-and-policies-on-users.md), [0025](0025-service-accounts.md), [0028](0028-uuid-primary-keys.md), [0029](0029-urn-resource-names.md), [0039](0039-delete-rows-past-their-retention-period.md)

## Context

Nothing recorded who gave a role, changed a policy, or created or revoked a client secret, or when ([KI-15](../product/known-issues.md), THR-27 in the [threat model](../product/threat-model.md)). The access module's tables keep no author, and it logged nothing. Identity logged creating and revoking a client secret, with the service account's and the secret's ids, but not who did it. A thief holding a service account's access token could create a client secret, revoke the owner's, and leave no trace that tells their requests from the owner's.

What must be answered after the fact: who made a change (a user, a service account, or the system), which action, on what, concerning whom, and when. The answer must not be lost when the change is kept, nor claim a change that was not kept. It must name nothing by a secret or by personal data beyond an id. And it must survive the deletion of what it names: the most telling record is often that a role or a service account was deleted.

## Decision

- **A record of each change.** `kernel::Change` holds:
  - `id`, a UUIDv7 made with it;
  - `at`, the change's time;
  - `by`, the actor (`kernel::Author`): a user or a service account by id (`actor.principal_id()`), or the system, or an anonymous caller;
  - `action`, the action the use case asked the authorizer for, as its module declares it (`access:AssignRole`);
  - `resource`, the URN of what it acted on, built with `kernel::urn` ([ADR 0029](0029-urn-resource-names.md)): the role given, the group changed, the user whose policies changed, the service account whose secret was made. A resource that the change creates is named by its own URN, not its collection's;
  - `related`, the URN of the other resource it linked or unlinked, if any: the policy attached, the group given a role, the client secret made or revoked;
  - `principal`, the id of the user or service account it gave something to or took it from, or the service account concerned.

  It lives in `kernel`, beside `Actor` and pages: two modules record the same shape, and a third that records will too. A contract and a bridge are for one module that calls another; this is a value that each module uses on its own. `platform::database` holds the SQL that saves and lists a module's records (`record_change`, `list_changes`), and `web` the wire type and the query (`ChangeDto`, `ChangeQuery`), as each does for pages.

- **Each module records its own changes, in its own schema** (rule 4): `access.changes` and `identity.changes`, with the same columns, keyed by the record's id (rule 16), and indexed for each filter, then the time, then the id. There is no foreign key: an actor or principal may belong to another module, and a record outlives what it names.

- **In the change's transaction.** Every write method of the access repositories (`PolicyRepository`, `RoleRepository`, `GroupRepository`, `GrantRepository`) and of identity's (`ServiceAccountRepository`, `ClientSecretRepository`) takes the `&Change` that records it, and the Postgres adapter saves it in the transaction that makes the change. A change is never kept without its record, nor a record without its change: if the record cannot be saved, the change is rolled back. Because the record is a parameter, a write cannot leave it out, and a new write method gets one by the same rule. The exception is a method that only deletes what stopped working, which changes nothing about who may do what: the retention sweep's `ClientSecretRepository::delete_stopped` ([ADR 0039](0039-delete-rows-past-their-retention-period.md)) takes no record (see Not recorded). The contract suites check both adapters: a change and its record are saved together, a write that fails records nothing, and a write whose record fails does not happen. The in-memory adapters record before they write, under the same lock, and refuse a record whose id is taken, as the primary key does.

- **Only what changed something.** A write that finds nothing to do returns `false`, or `Revocation::AlreadyRevoked`, and records nothing: attaching a policy twice, removing a member who is not one, revoking a revoked secret, deleting what is gone. A link keeps the time of the change that made it. A `PUT` of a policy, role or group writes its whole state, and records each time, even when the state was the same: it is a deliberate write by an admin, and comparing before writing would race with other writes.

- **What is recorded, and as what:**

  | Use case | `action` | `resource` | `related` | `principal` |
  | --- | --- | --- | --- | --- |
  | Write or delete a policy | `access:PutPolicy`, `access:DeletePolicy` | the policy | | |
  | Write or delete a role | `access:PutRole`, `access:DeleteRole` | the role | | |
  | Write or delete a group | `access:PutGroup`, `access:DeleteGroup` | the group | | |
  | Attach or detach a role's policy | `access:AttachRolePolicy`, `access:DetachRolePolicy` | the role | the policy | |
  | Give or take a role | `access:AssignRole`, `access:RevokeRole` | the role | | the user or service account |
  | Attach or detach a principal's policy | `access:AttachUserPolicy`, `access:DetachUserPolicy` | the user or service account | the policy | the user or service account |
  | Add or remove a group member | `access:AddGroupMember`, `access:RemoveGroupMember` | the group | | the member |
  | Give or take a group's role | `access:AssignGroupRole`, `access:RevokeGroupRole` | the role | the group | |
  | Attach or detach a group's policy | `access:AttachGroupPolicy`, `access:DetachGroupPolicy` | the group | the policy | |
  | Create or delete a service account | `identity:CreateServiceAccount`, `identity:DeleteServiceAccount` | the service account | | the service account |
  | Create or revoke a client secret | `identity:CreateClientSecret`, `identity:RevokeClientSecret` | the service account | the secret, `urn:bento::identity:client-secret/<id>` | the service account |
  | Take away all that a deleted principal held, in access (`GrantRepository::forget`; see the amendment) | the deleting use case's: `identity:DeleteServiceAccount` | the principal | | the principal |
  | Install the built-ins at startup | `access:PutRole`, `access:PutPolicy`, `access:DeletePolicy` (retiring) | the role or policy: no record names an attachment that installing makes, or that retiring takes away | | |

  The resource is what the use case asked the authorizer about, except where that was a collection: a new service account is named by its own URN. `client-secret` is a resource type of identity's `MODULE_ACCESS`, so that its URN is one a policy could name.

- **The system as the actor** for what no request does: installing the built-ins at startup, and the commands `bento grant-role`, `attach-policy` and `detach-policy`, which run as `Actor::system()`. The record does not say which operator ran a command: only the host's own logs can, where a project keeps them.

- **Not recorded:**
  - sign-ups, sign-ins, sessions and the exchange of a secret for a token, which change who is calling, not what they may do; a secret's `last_used_at` keeps its last exchange until the retention sweep deletes the secret;
  - feature rollouts, which say what is released, not who may use it: a rollout keeps who set it last (`updated_by`), and the features module logs each change;
  - the retention sweep's deletions ([ADR 0039](0039-delete-rows-past-their-retention-period.md)): of refresh and email-link tokens, and of client secrets that stopped working, because they expired or were revoked, `AUTH_TOKEN_RETENTION_DAYS` or more before. Such a secret proves nothing any more, nor does any access token made with it, which lived an hour at most. What stopped it was recorded when it happened, if anyone did it: a revocation as `identity:RevokeClientSecret`, while an expiry is no one's act, but the end of the lifetime its creator gave it. Its records stay and name it (`related`), so a list narrowed to its URN still shows who created it and who revoked it.

- **Reading them.** Each module has a use case, `ListChanges`, behind its own action, `access:ListChanges` and `identity:ListChanges`, on `urn:bento::<module>:change/*`. Only `AdministratorAccess` allows them out of the box: the read-only policies list their actions one by one and leave these out, since a record of who holds what is itself sensitive. They are served at `GET /api/v1/access/changes` and `GET /api/v1/identity/changes`, and as `accessChanges` and `identityChanges` in GraphQL: a page at a time, the newest first, by keyset ([ADR 0018](0018-keyset-pagination.md)), narrowed by `actor`, `principal`, and `resource`, which matches `resource` or `related`. They read from the module's reader, so they may lag a moment. Behind an identity provider, identity's list answers `identity.provider_managed`, as its other service-account operations do. There is no merged list: merging would make `server` read two modules' data for one answer, and a client that wants one merges the two by `changedAt`.

- **A copy in the logs.** After a change is saved, its use case calls `change.trace()`, which emits an INFO event, `change recorded`, with the record's id, the actor's kind and id, the action, the URNs and the principal's id. The event logs the resource and related URNs as stored. Policy, role and group URNs include names chosen by admins. Policy names accept email addresses, so a person's address can appear in a policy URN. Keep personal data and secrets out of resource names, and account for existing names when setting log access and retention. It is emitted inside the request's span, so a log backend ties it to the request's id, route and trace. It replaces identity's `service account created`, `service account deleted`, `client secret created` and `client secret revoked` events.

- **Kept for good.** Nothing updates or deletes a record: no port has a method for it, and no job sweeps the tables. The tables are the exception to the rule that a table that grows with use gets a retention period, which the sweep of [ADR 0039](0039-delete-rows-past-their-retention-period.md) applies: a trail that expires loses the evidence of what is found late, and a stolen credential is often found months after it was used. The tables grow by one row for each change to access or to a service account: admins make those by hand, and a service account that rotates its own secrets adds up to two a rotation, one for the secret it creates and one for the secret it revokes. They do not grow with users' requests. A project that must delete records after a time, or for a person, decides how, and records that decision in an ADR of its own.

- **No author columns on the existing tables.** The records answer who created, changed or deleted each policy, role, group, link and service account, and when, from the release that brings them in: for what was created since, the newest record names the last change, and the oldest since its last deletion or removal names who created it, while writes to the same policy, role, group or link do not overlap. A use case reads the time before it writes, and the write that commits last is the one that stays, so two writes that overlap may be recorded in the reverse of the order they took effect. A link that installing the built-ins makes is the exception: no record names it (the install's row above), so the change that made it is the system's record of the role or policy installed with it, and the oldest record that names the link is that of the next change to it, such as an admin detaching it, which names that admin, not who made the link. A name can be used again: a policy, role or group that is deleted and written again has the same URN, and a link that is taken away and given again names the same pair, so the oldest record of all may name who created one that is gone. Nothing is filled in for what came before. What existed already has no record of its creation, and its oldest record is the first change since, which names who made that change, not who created it. Columns such as `created_by` and `updated_by` would answer less, and disagree with the records sooner or later:
  - a deleted row takes its columns with it, while the record of its deletion stays;
  - `updated_by` keeps only the last author, and the records keep every one;
  - the link tables, such as `role_assignments`, have one row per link, which a removal deletes: only a record keeps who took a role away;
  - each column would be a migration on an existing table, expanded in one release and filled from a job in another, for a second copy of what the records already say.

  So the records are the one source for who made a change.

- **Rejected:**
  - **An audit module that the others call.** The record and the change would be in two schemas, perhaps two databases (`<MODULE>_DATABASE_URL`), so no transaction could hold both: the record could be lost, or claim a change that was rolled back, unless an outbox and a job carried it there later.
  - **Database triggers.** A trigger does not know the actor or the action, unless each transaction sets them first, which the in-memory adapters cannot mirror and which a forgotten setting turns into a wrong record.
  - **The logs alone.** A log is sampled, filtered and kept for weeks, and a project may send it nowhere. The event is a copy, not the record.
  - **The caller's address and user agent in the record.** They are personal data, and the request's logs, which the event is tied to, already hold what the project chose to keep of them.

## Consequences

- Who did what to access and to service accounts, and when, can be answered from the database, and a thief who rotates a service account's secrets leaves a record naming the token's principal. The records are not tamper-proof: whoever can write the database can edit them. A log backend that the database's owner cannot edit holds the copy that shows it, and a project may also deny its application login `UPDATE` and `DELETE` on the two tables.
- Each change to access, and each service-account change, writes one more row, and runs in a transaction where some were a single statement.
- Every write method of the six repositories takes a `Change`, and so do `AccessGrants::forget_principal` and identity's `PrincipalGrants::forget`, so a project's own adapters of them change too, and the access writes other than `save` and `install` return whether they changed anything. The retention sweep's `ClientSecretRepository::delete_stopped` takes none.
- The records hold users' and service accounts' ids, in `actor_id`, `principal_id` and in URNs, for good. Erasing a person ([KI-16](../product/known-issues.md)) has to decide whether their records keep those ids, which name no one once the user is gone, or lose them.
- While the previous release still serves, during a rollout or after a rollback, its instances make changes without records: the migrations only add the tables, which that release does not know. Changes are recorded completely once no earlier instance serves.
- A module that comes to change who may do what records the same way: a `<module>.changes` table with the same columns, a `ChangeLog` port, and a `ListChanges` use case behind `<module>:ListChanges`.

## Amendment, before merge: taking away a deleted principal's grants is recorded

The first version of this decision left `GrantRepository::forget` unrecorded. That method takes away every role, group membership and policy of a principal that its module deleted, and the deleting module records the deletion. Review found the gap this leaves. Deleting a service account takes its grants away in access's transaction, then deletes the account in identity's. If the second step failed, the grants were gone with no record anywhere. The retry, which finds nothing left to take, recorded only the deletion. So `forget` is a write like the others:

- `GrantRepository::forget(principal, &change)` saves one record in `access.changes`, in its transaction, for all it took away, and returns whether it took anything. Doing it again records nothing. `AccessGrants::forget_principal` and identity's `PrincipalGrants::forget` carry the `Change` from the module that deletes the principal, since access does not know who deleted it, or why.
- The record is the deleting use case's: its actor, its action (`identity:DeleteServiceAccount`), the principal's URN as `resource`, no `related`, and the principal's id as `principal`. `DeleteServiceAccount` makes one such record for each module's write, each with an id of its own, so a client that merges the two lists keeps both.
- A caller that acts for no request, such as a background job that erases a deleted user's data, records the system as the actor (`Actor::system()`), with the action of the use case it works for, such as `users:DeleteUser`, and the principal's URN (`urn:bento::users:user/<id>`).
- `AccessGrantsService` logs the record once it is saved, whoever calls it.
- One record for all that was taken, not one for each grant: what the principal held is in the records that gave it, for what was given since this release.
