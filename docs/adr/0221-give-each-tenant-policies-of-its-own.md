# 0221. Give each tenant roles and policies of its own, under those of the deployment

- Status: accepted
- Date: 2027-01-01
- Amends [0009](0009-access-module.md): with tenants on, two layers of policies decide, the deployment's and the tenant's
- Amends [0029](0029-urn-resource-names.md): the tenant's place in a resource's name is filled for what is a tenant's
- Amends [0013](0013-feature-flags.md): rollouts are the deployment's, and no tenant's admin sees or changes them
- Amends [0182](0182-count-only-the-rows-that-bento-signed-where-they-give-access.md): a signature covers whose row it is
- Amends [0183](0183-list-who-may-be-an-admin-in-the-settings.md): `ACCESS_ADMINS` is about the deployment's layer alone
- Amended by [0223](0223-read-each-layer-within-its-own-rows.md): a request asks for each layer by itself, within its own rows, and the authorizer finds which requests are about the caller's own account
- Related: [0220](0220-keep-each-tenants-rows-apart.md), how rows are kept apart, and [0222](0222-let-one-account-belong-to-several-tenants.md), who belongs to a tenant

Nothing here was built when this was accepted.

## Context

Every tenant starts with the same built-in policies, such as `IdentityUserSelfService`, which lets people change their own password. Its admin replaces them for that tenant's people alone, and may write policies ([#88](https://github.com/nilesuan/bento-rs/issues/88)). A system admin decides what holds above all tenants, and sees no tenant's data unless a policy says so.

Today one set of roles and policies serves everyone, and `AdministratorAccess` allows `*` on `*`. Two things follow. A tenant's admin who holds that policy must reach nothing outside the tenant, whatever they write. And a system admin who holds it must not read every customer's data by it.

**Where the tenant goes in what policies say:**

1. **In every pattern.** Each built-in policy, and each that a tenant's admin writes, names the tenant. Then a policy copied from one tenant to another is wrong, and `*` has to be refused in some places and not in others.
2. **In the deployment's policies alone.** Within a tenant, a name is what it is today, and means that tenant.

**Where a tenant's built-in roles and policies are kept:**

1. **Copied to each tenant.** Bento and its examples ship 19 policies. A thousand tenants then have 19,000 copies, which each start compares, and a release that changes one writes a thousand times.
2. **Once, in the code**, with what a tenant's admin changed kept beside it.

## Decision

### Whose a thing is

**Each module says of its types of resource whose they are**: a tenant's, which is the default; the deployment's, such as people's accounts, features, dead jobs, and the tenants themselves; or both, such as roles, policies and service accounts, which the deployment has too.

A use case names a thing as it does today, `urn:bento::orders:order/<id>`. The authorizer, and what writes a record of a change, fill in the tenant that the actor is in: `urn:bento:<tenant>:orders:order/<id>`. Where the name is not filled, the thing is the deployment's. So no use case changes, and none can name another tenant's thing.

### Two layers

A caller in a tenant holds what the deployment gives them, and what the tenant gives them. A caller in none holds the first alone.

| The request is about | What the tenant's policies say | What the deployment's say |
| --- | --- | --- |
| A thing of the tenant's | Counts | A `Deny` counts. An `Allow` counts where its pattern names the tenant's place, as `urn:bento:*:orders:order/*` does. `*` alone does not |
| The caller's own account, such as their password | Counts | A `Deny` counts |
| Anything else of the deployment's | Does not count | Counts |

As before, a `Deny` that counts wins, and what nothing allows is refused.

- **So `*` on `*` means everything of that tenant's, and the caller's own account, when a tenant's admin writes it.** It is no more dangerous than what they have already. `AdministratorAccess` stays as it ships.
- **A tenant's admin can take away what people do with their own account** while they are in that tenant. The same person in another tenant, or in none, is not affected.
- **No tenant's admin can undo a `Deny` of the deployment's.**
- **A system admin reads a tenant's data only by a policy that names tenants' things**, one tenant's or every one's. Attaching it is on record, as attaching any policy is.
- **What belongs to a tenant cannot be reached outside of one.** A person who is in no tenant looks after their account, and no more.
- **Each layer tests its own facts.** `principal:Role` and `principal:Group` hold the roles and groups of the layer whose policy asks, so that a tenant's `admin` is never taken for a system admin. `principal:Tenant`, a new key, holds the tenant's id, and is missing outside of one.

A use case says when a request is about the caller's own account, once it has compared the two, as identity does today for a service account that rotates its own secrets (`AccessRequest::on_own_account`).

A policy of a tenant's that names a tenant is refused, as today. In one of the deployment's, the tenant's place takes a tenant's id or a wildcard.

### What a tenant holds

**What ships with a release holds in every tenant by the code, and is copied to none.** A tenant's rows are its own roles, groups and policies, who holds them, and, for a built-in role, which policies its admin attached to it and which they took off. So a tenant that changed nothing has no row, a start goes over the deployment's rows alone, and what a release adds reaches every tenant at once, also one whose admin took something else off.

**A person has a row for each tenant that signs what they hold there**, beside the one for the deployment. Names are unique in a tenant.

**A signature covers the tenant**, so that nobody who can write to the database moves an admin's row from a tenant of theirs to another. The deployment's own is left out of what is signed, as a null is. So every signature from before stays good, and the release before finds good what this one signs, as long as there are no tenants.

**A request reads both layers with one query**, across tenants, which names the two. The code then compares the tenant that each row holds with the one that it asked for.

### The proof

What the table above says is one pure function in `access-domain`, from whose the thing is, what each layer says, and whether the pattern names the tenant's place, to yes or no. It states its contract, and Verus proves it ([ADR 0091](0091-prove-what-tests-cannot-cover-with-verus.md)): among others, that no tenant's policy has a say in anything of the deployment's or of another tenant's, and that a `Deny` of the deployment's always holds.

## Not taken

- **What the deployment allows is the most that a tenant may do**, as Amazon's service control policies work: both layers would have to allow. The deployment then has to allow everything by default, and one narrow policy that somebody attaches there takes the rest away from everyone. A `Deny` does the same, and says so.
- **A tenant's admin attaches policies, and writes none.** They reach nothing outside the tenant, so nothing is gained.
- **A role that a system admin makes for all tenants.** What holds above them all is a policy on the deployment's `authenticated` or `service`. More can come when somebody needs it.

## Consequences

- Tried on 2026-12-31 (UTC), with Bento's own policy code and the policies that it ships, in 24 cases: a member, a tenant's admin, a system admin outside a tenant and in one, with and without a policy that names tenants' things, and one person in two tenants. All came out as the table says.
- A deployment without tenants has one layer, and evaluates it as before: the same names, policies, answers and records.
- A module of a project's that says nothing has its things with the tenants, which is the safe side: outside of a tenant nobody reaches them.
- Of the deployment's roles, `authenticated` and `service` hold for each caller in every tenant as well. So a `Deny` for everyone belongs there.
- `bento admins` lists the system admins, and each tenant's with `--tenant`.
- An admin of the deployment who reads a policy sees which tenants' things it reaches by the tenant's place alone, and need not know what each module calls its things.
