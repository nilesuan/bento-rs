# 0183. List who may be an admin in the settings, for a project that wants it strict

- Status: accepted
- Date: 2026-12-29
- Amends [0009](0009-access-module.md): where `ACCESS_ADMINS` is set, policies alone no longer make an admin
- Amends [0100](0100-give-a-role-by-the-users-id-never-by-an-address.md): there, `bento grant-role` refuses an id that is not on the list, if the role gives an admin's power
- Related: [0025](0025-service-accounts.md), [0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md)
- Amended by [0221](0221-give-each-tenant-policies-of-its-own.md): `ACCESS_ADMINS` is about the deployment's policies alone, and no tenant's

## Context

Signatures ([ADR 0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md)) keep whoever can write to the database, and has nothing else, from making themselves an admin. They cannot tell whether a row is still true. Somebody who was an admin once, and kept the rows of that time, is one again when they put them back, until the module's key has changed: the 14th of the 15 ways of [#462](https://github.com/nilesuan/bento-rs/issues/462). And with `APP_ENCRYPTION=off`, nothing is signed at all.

The maintainer decided on 2026-12-26 (UTC) that a list of admins in the settings is a strict extra beside the signatures, which takes a restart to change, and that taking an admin's rights away works at once, without one. What follows is how the list works, and a command that shows who has such rights.

Not taken:

- **The list alone makes an admin.** Then nobody could take the rights away without a restart, and no record would say who gave them.
- **A list of the roles that need it.** The database says what a role allows, and any policy may hang on any role. What counts is the power, and not what it is called.
- **Addresses in place of ids.** An address does not say whose account it is ([ADR 0100](0100-give-a-role-by-the-users-id-never-by-an-address.md)), and whoever can write to the database can change one.
- **Judging all that a person holds together**, so that two statements that allow everything between them do not count either. Whether a policy counts would then depend on whatever else its holder has, and nobody could tell by reading it.

## Decision

**`ACCESS_ADMINS` holds the ids of the users and service accounts that may be admins**, separated by commas. Unset or blank, nothing changes. Each process reads it as it starts. What is no id stops every command that reads the settings, with an error that names the variable and does not repeat the value, which may be an address.

**Whoever is not on the list gets nothing of an admin's power**, whichever way they came by a policy. For them, and for whoever sends no token:

- a statement that allows every action that the program's modules declare does not count. It may say `*`, name them all, or leave none out with `NotAction`, and be about any resource, under any condition;
- an action that changes who may do what is refused, whatever allows it.

A `Deny` always counts. The answer is the one of whoever has no policy for it: 403 `authorization.denied`, or the 404 that hides somebody's data.

**The list gives nothing.** An admin is on it and has the role, a group or a policy that makes them one, as before. So taking that away works from their next request, on every instance. The system is not affected: whoever runs a command says what its settings are.

**A module marks each action that changes who may do what**, where it declares it: `Action::new("access:PutPolicy").decides_access()`. In `access`, those are all that write. In `identity`, they are what makes or deletes a service account or a client secret of one, since whoever has the secret acts as the account. A test in each of the two goes over the module's actions, and fails for one that is neither marked nor on a short list with the reason. A project marks an action of its own in the same way.

**One thing goes on without the list: a service account that rotates its own client secrets.** It gives nobody anything new. So these two actions are marked `decides_access_of_others()`, and identity's use case says on its request that the account is the caller's own (`AccessRequest::on_own_account`), once it has compared the account with the actor. Nothing that a request sends says so, and `access` needs to know nothing of identity's names.

**`bento grant-role` refuses an id that is not on the list**, where the role gives any of this power. It names the setting, and changes nothing. The API gives the role as before, since the instance that answers knows only the list that it started with, and an admin may give the role first and have the list changed after it. Until then, the role gives nothing of that power.

**`bento admins` prints everyone who has this power**, with the list or without: a line for each user and service account, with whether they are on the list, and by which policy, role and group they have it. Where a role that people have without being given it, such as `authenticated`, has such a policy, it says that every user has it. It names the ids on the list that hold nothing. It marks an id that a user has, and that a service account has or ever had: Bento gives no two the same, so somebody added one of them to the database, to do as that one what the other may ([ADR 0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md#consequences)). Whether the account's row counts makes no difference, nor whether it is still there, since whoever adds the user can change that row, or delete it: the record of its making names the id for good. It shows what is stored, and marks what counts without a signature, and what does not count. So an operator looks at it before `bento keys rotate --all` signs what is there. It reads through a port of its own, `StoredGrants`, so that nothing that decides can read what does not count.

**A start says how it is**: with the list, how many ids are on it, and with `APP_ENCRYPTION=off`, that whoever can change the database can make themselves an admin.

## Consequences

- With the list, nobody becomes an admin by the database alone, nor by a role that they were given or took. It takes the settings and a restart too. Without it, a request costs what it did. With it, whoever is not on it costs a few comparisons more.
- **It does not stop whoever signs in as somebody on the list**, with a session, a link or a password of theirs: ways 7 to 11, 13 and 15, and 12 for a service account that is on it. Nor does it stop whoever adds a user with the id of such a service account. That is what signing and encrypting are for. So the list is no reason to turn `APP_ENCRYPTION` off.
- **Each statement is judged alone.** One that leaves out a single action is a statement like any other, and so are two that each allow a half. They may show whoever has them everybody's data, but never let them change who may do what. While nothing is signed, whoever can write to the database can write such a policy too.
- Whoever manages service accounts, groups or roles has to be on the list as well, also where a policy lets them give one role alone. That makes them no admin, since the list gives nothing.
- `users:DeleteUser` is not marked, though it takes away what somebody has: it gives nobody anything.
- **Neither the answer nor the log says that the list is the reason** for a refusal. When an admin is refused what they should be able to do, look at `bento admins`.
- **An empty variable is no list**, as for every other setting, and not a list of nobody. A deployment that sets it to nothing by mistake is back to what policies say. The start's line and `bento admins` show it.
- Instances that started at different times may have different lists. So to take an admin away, take the role first, and then the id with the next deployment. Until that, their old rows would still count again.
- `bento admins` says too much rather than too little. It does not take off what a `Deny` or a condition leaves out. It reads several times, so it may miss what changes meanwhile. Like each command that wires the modules, it first puts back the built-in policies.
- A deleted user's id stays in the settings until somebody takes it out. `bento admins` shows it as `nobody`.
- **Nobody hides an admin from `bento admins` behind other rows.** It looks up many ids at once, and where that fails, it finds the one whose row cannot be read, says so in its line, and goes on. When its time runs out, it prints whom it found until then, and says that these are not all. Either way it ends with an error, as it does for an id that both a user and a service account have.
- **Nor do they hide a user whom they gave the id of a service account**, by one statement more on that one's row. Whoever owns the tables can, and whoever may create an operator in the database: they can take the record of its making away, or keep the server from finding it. And whoever writes to the database can have an honest user marked, by a row or a record that they add. The [runbook](../product/runbook.md#cybersecurity-procedure-selection) says how to tell the two apart, and how each mark goes.
- Where a list is set, the admin that `bento seed` makes for development is none.
- The new code that decides goes over statements with the matcher that Verus has proven ([ADR 0091](0091-prove-what-tests-cannot-cover-with-verus.md)), and its tests cover each of the few cases, so it states no contract of its own.
