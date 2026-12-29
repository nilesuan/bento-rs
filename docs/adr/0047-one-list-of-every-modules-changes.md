# 0047. Give admins every module's records of changes in one list

- Status: accepted
- Date: 2026-12-07
- Amends [0041](0041-record-changes-to-who-may-do-what.md)
- Amended by [0049](0049-record-every-admin-action.md): the one list also holds the records of every other module that records admin actions
- Amended by [0181](0181-change-the-keys-while-the-server-runs.md): it also has the new versions of the modules' keys, which the framework lists for a module that offers no records itself

## Context

Since [ADR 0041](0041-record-changes-to-who-may-do-what.md), access and identity each record who changed what callers may do, and when, in their own schema, and each serves its own list: `GET /api/v1/access/changes` and `GET /api/v1/identity/changes`. ADR 0041 chose no merged list: "merging would make `server` read two modules' data for one answer, and a client that wants one merges the two by `changedAt`."

On 2026-12-07 the maintainer asked for audit logs for admins. They chose one list of every module's records, read through what each module offers, with each module's own list kept. More modules are to record changes: users, features and jobs next. A client that merges by `changedAt` has to keep a cursor for each module and read from each in turn. One list answers "who did what, and when" in one read, with one cursor.

Ways to merge:

- **In `server`.** `server` holds no rule, and merging pages is one.
- **A bridge per module.** This is rule 3's way: the module that merges declares a port, each module that records offers a contract, and a bridge joins each pair. Every bridge would only delegate, and each module that starts recording would need a contract crate and a bridge.
- **A copy of every record in one table**, carried there by an outbox and a job. ADR 0041 rejected an audit module that the others call. The copy would lag behind the change, could fail apart from it, and would be a second copy to keep from edits ([ADR 0046](0046-refuse-edits-to-records-of-changes.md)).
- **A port in the kernel that each module that records changes implements**, as `UserEraser` is ([ADR 0042](0042-erase-a-user-in-every-module.md)): it is what every such module offers, and `server` collects them.

## Decision

- **`kernel::ChangeRecords`** lists a module's records with a filter and a page, as the module's own list does. Access and identity implement it in their application layers, over their `ChangeLog`, and offer it as `change_records()`. It asks the authorizer nothing, as a call between modules carries no actor. It names what the module's own list asks, if the module has one (`own_list`).
- **An `audit` module that holds no data.** Its domain declares `audit:ListChanges` on `urn:bento::audit:change/*`. It has one use case, `ListChanges`, with its REST route and GraphQL field. It has no contracts, no infrastructure and no schema.
- **The REST handler parses cursors before calling the use case.** `query.page()` returns `page.invalid_cursor` for malformed `after` or `before` values, such as invalid base64 or an unknown cursor version. `CurrentActor` allows anonymous requests through, so this error can occur before authorization even for an anonymous caller.
- **The use case authorizes before checking the cursor's key.** In `ListChanges::execute`, `page.position::<TimeAndId>()` rejects a cursor for another list order or an invalid time-and-ID payload with `page.invalid_cursor`, before reading any module. It accepts any valid position without checking whether a page issued it. It reads the page from each module with the same filter and cursor, and merges them with `PageRequest::merge`. Every list is in the same order, time then id, and ids are version 7 UUIDs, unique across modules. So a cursor of the merged list is a cursor of each module's list, and each module's page holds every one of its records that the merged page holds. A module that cannot answer fails the list, and the logged error names the module.
- **A module's own list guards its records in the one list too.** After `audit:ListChanges`, the use case asks what each module's own list asks, as `own_list` names it: `access:ListChanges`, and `identity:ListChanges` while identity is in the list. A caller that a policy denies one of them, even one it allows `*`, is refused the whole list, never shown it without that module's records. A module with no list of its own names nothing to ask. Asking only `audit:ListChanges` would let a caller allowed `*` read a module's records that a policy denies it, and an earlier release cannot save the deny of `audit:ListChanges` that would stop that.
- **It is served at `GET /api/v1/audit/changes`**, with `actor`, `principal`, `resource`, `limit`, `after` and `before`, and as `auditChanges`, like the modules' own lists. Only `AdministratorAccess` allows `audit:ListChanges` out of the box.
- **`server` lists the modules** in `Modules::wire`: access, and identity while this server keeps the accounts. Behind an identity provider, identity is left out, as its own list then answers `identity.provider_managed`.
- **The modules' own lists stay**, behind their own actions, for a project that lets someone read one module's records but not the others'.

## Consequences

- An admin reads every change in one list, a page at a time, with one cursor.
- A page reads one record more than it holds from each module, so its cost grows with the number of modules that record changes. Each read uses the module's index on its filter, then `(changed_at, id)`.
- A module that starts recording changes implements `ChangeRecords` and is added to the list in `server`. Nothing else changes.
- A module that does not answer fails the whole list, as its own list fails too. The other modules' own lists still answer.
- A cursor names a place in the list's order, not the modules it was read from. So a walk that outlasts a change of the list's modules, such as a release that adds one or a change of `AUTH_PROVIDER`, does not show the added module's records in the pages it read before the change. It shows them when it starts again. A cursor that named its modules would refuse, during every rollout that adds one, a walk whose pages come from old and new instances.
- The records stay where ADR 0041 put them: in each module's schema, written in the change's transaction, and the database refuses edits to them (ADR 0046).
- `audit:ListChanges` is new, so an instance of an earlier release, during the rollout or after a rollback, refuses to create or update a policy that names it (`access.invalid_policy`). It still applies the policy as stored, and warns at start that the policy is stale. A project puts such a statement in a policy of its own, so that its other policies can still be changed there.
- A caller reads the one list only where it may read each module's own list as well: admins may, and a deny of a module's list holds in the one list. A project that lets someone read one module's records gives them that module's list.
