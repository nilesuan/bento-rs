# 0223. Read each layer of policies within its own rows, and sign what somebody holds in a tenant under an id made of the two

- Status: accepted
- Date: 2027-01-01
- Amends [0221](0221-give-each-tenant-policies-of-its-own.md): a request in a tenant asks for each layer by itself, in place of one query across tenants, and the code finds which requests are about the caller's own account
- Amends [0028](0028-uuid-primary-keys.md): what somebody holds in a tenant, and what its admin made of a built-in role, have a UUIDv8 made of two ids
- Amends [0032](0032-retire-built-ins-by-name.md): what becomes, in a tenant, of a role that leaves the code
- Amends [0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md): `clear-grants` finds whose a row is, and works for that tenant
- Related: [0220](0220-keep-each-tenants-rows-apart.md), how Postgres hides a tenant's rows

## Context

[0221](0221-give-each-tenant-policies-of-its-own.md) settled which policies decide in a tenant. Building that (#88) showed where it was wrong, and what it had left open:

- **One query for both layers has to look across tenants**, past what Postgres hides. It is the query of every request. One wrong condition in it would give somebody what they hold elsewhere, and nothing behind the code would stop it.
- **A person now has several rows that say what they hold**, one for each tenant. A request finds theirs by its primary key, which until now was the person's own id.
- **A tenant has the built-in roles and policies without a row of its own.** During a rollout, servers of two releases differ on what those are, and a release may take one away.
- **No tenant's admin could have given anybody a policy.** `access:AttachUserPolicy` names a person's account, and accounts are the deployment's.
- **An operator who repairs a row knows its table and its id**, from the log, and not whose it is.

**How a request finds what somebody holds in a tenant:**

1. **By a key of two columns**, the tenant and the person. The release before writes these tables too, and counts on the keys as they are. What signs a row knows it by one id.
2. **By an id that is made at random**, with an index on the two columns. Each request then looks the id up first, and the row has to say, signed, whose it is.
3. **By an id that is made of the two.**

## Decision

### Each layer within its own rows

**A request in a tenant runs two queries at the same moment**: one that works for the tenant, and one that works for the deployment. Postgres holds each to those rows, and both have to answer. So nothing that a request runs looks across tenants.

Three things still do, and no request of a tenant's waits for them: a policy, or a role, that leaves the code for good takes its links in every tenant along, and `clear-grants` asks whose a row is.

### One row for what somebody holds in a tenant

**Its id is made of the tenant's id and theirs**, as a UUIDv8: the first 16 bytes of a SHA-256 hash. A tenant's row of a built-in role has one of the same kind. For the deployment the id stays the person's own, so every row from before is right as it is, signature included.

- A request finds it by its primary key, as before.
- **The signature covers the id, and so the tenant and the person.** Whoever moves a list to another tenant, or to somebody else there, has a row that does not count.
- **The row says whose it is, too**, in `principal_id`, for the lists that an admin reads. Nothing signs that. It counts only where the id comes from it, and no request depends on it.
- How the id is made never changes, or everybody would lose what they hold. A test pins it.

### What ships

**In a tenant, a built-in policy says what the code says**, whatever the deployment's row of it does.

**Where a tenant's list names a built-in that this server does not know**, since one of another release gave it, the store reads once more, in one snapshot, and takes the name and the document from the deployment's rows, signed as ever. No other request pays for that.

**A tenant's own role or policy goes before a built-in one that gets its name later.** So no tenant's admin can stop a release, and no release takes a role away from a tenant. Whoever holds the built-in one by what ships holds it all the same. A tenant that deletes its own has the built-in one from then on.

**When something leaves the code:**

- **A policy** goes off the lists of every tenant, in the transaction that deletes it.
- **A role** stays in the deployment as an ordinary one, which is then the deployment's own. So no tenant has it any more: no list there shows it, and it gives nobody anything. The tenants' rows stay as they are, and going back a release brings everything back. They go once an admin of the deployment deletes the role. Until then, no tenant can make a role of that name (`access.name_taken`).

### What a request is about

**An action says so where it is about what somebody holds in the tenant**, though it names their account: `Action::within_tenant`. Access's five about a person's policies, roles and groups do.

**The authorizer finds by itself that a request names the caller's own account.** 0221 had each use case say so, and one that forgot would have kept people from their own password. A use case still says it where the request names something else of the caller's, such as an app that they let in, once it has compared the two (`AccessRequest::on_own_account`).

**Whoever enters a tenant without being in it** ([0222](0222-let-one-account-belong-to-several-tenants.md)) holds there what the deployment gave them, and nothing of the tenant's, not even what it gives all its people: `Actor::visiting`.

**A policy that could never apply is refused when it is written.** With tenants on, that is one of the deployment's that names a tenant's thing without the tenant's place, such as `urn:bento::orders:order/*`, or a tenant where no tenant has any, such as `urn:bento:<id>:users:user/*`. The answer says how to name it. In a tenant's own policy, naming a tenant is refused, and `*` in the place means that tenant.

### Operators

`bento admins`, `attach-policy` and `detach-policy` take `--tenant <id>` as their first words, and work for that tenant alone. `clear-grants` takes none: it finds whose the row is, says so, and its record is that tenant's. A built-in role that it empties has no policy left in that tenant, of those that ship with it either, until somebody attaches one again. `grant-role` is for the deployment alone: in a tenant, a role goes with being a member of it.

## Consequences

- A request in a tenant takes one query more than one outside, at the same moment, and so a second connection for as long as that runs. What it costs is not measured yet.
- Without tenants there is one layer, one query, and the ids, names, answers and signatures of before.
- **Nobody notices when a tenant's row of a built-in role is deleted together with its lists.** The role is there again as it ships, so what the tenant's admin had taken off it is back ([KI-90](../product/known-issues.md#ki-90-what-a-tenant-took-off-a-built-in-role-deleted-at-once)). [KI-72](../product/known-issues.md#ki-72-all-that-somebody-holds-deleted-at-once) is the same for a person.
- Turned off again, tenants' rows stay where they are, hidden from a server whose login does not own the tables. Where it does own them, access refuses every request that meets such a row, since it is somebody else's: give the server a login of its own first.
- Each of the module's tables but the keys' got its column and its index, in two migrations of its own, which change no row that is there. The release before goes on writing to them. A name is unique in the whole deployment until `bento migrate` runs with tenants on, and in its tenant from then on.
- Everything that the store does is tested in a tenant as well as in the deployment, against both of its adapters, and with 24 ways to change a tenant's rows with SQL. None of them gives anybody anything.
