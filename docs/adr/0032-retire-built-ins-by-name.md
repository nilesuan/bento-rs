# 0032. Retire built-in roles and policies by name, and leave the ones a build does not know

- Status: accepted
- Date: 2026-12-06
- Amends [0009](0009-access-module.md)
- Amended by [0040](0040-leave-a-newer-releases-jobs-and-built-ins.md): each built-in records the revision of the built-ins that wrote it, and a build leaves what a later revision wrote as it is
- Amended by [0126](0126-a-modules-migrations-go-with-the-module.md): the built-in policies of a module that is removed are listed in a later release, since the one before still needs them
- Amended by [0134](0134-plug-modules-in-through-one-trait.md): each module lists the policies that it retired, in its `MODULE_ACCESS`, and the program those of a module that is gone, with `Bento::retired_policies`
- Amended by [0223](0223-read-each-layer-within-its-own-rows.md): what becomes, in a tenant, of a role that leaves the code

## Context

[ADR 0009](0009-access-module.md) decided that built-in roles and policies come from the code: installed at startup, "detached and deleted when the code drops them". `InstallBuiltIns` read "dropped" as "stored as built in, and not in this binary".

That holds while only one release runs. During a rollout, after a rollback, or when an operator runs a command from an older image, an older binary starts against data that a newer one installed. It cannot tell a built-in that a newer release added from one that an older release dropped, so it treated both as dropped:

- it deleted the newer built-in policies, with every attachment an admin had made;
- it turned the newer built-in roles into ordinary roles, and the newer binary then refused to start, since an ordinary role held a built-in name.

The review of #1 reproduced this with two binaries on one database, and [KI-14](../product/known-issues.md) recorded it.

Two other gaps came with it:

- a new built-in role was saved alone, and the built-in policies that already existed were attached to it later. A start that stopped between the two left the role without them for good;
- two modules could ship built-in policies with the same name, and each start rewrote the stored policy with the later one.

The options were to:

1. record which release installed the built-ins, and never sync down to an older one. That needs a version that orders builds, which the template does not have before its first release, and a development build between releases would not change it;
2. retire only what the code names as retired, and leave a built-in it does not know as it is;
3. keep the behaviour, and tell operators never to start an older binary.

## Decision

- **A build retires only what it names.** `server/src/modules.rs` lists the built-in policies the code no longer ships, `RETIRED_BUILT_IN_POLICIES`, and `access_domain::authorization::RETIRED_ROLES` the roles. At startup, a retired policy is detached from every role, group and principal, then deleted, as before; a retired role is kept as an ordinary role, with its members and policies.
- **A built-in that a build neither ships nor retires is left as it is.** A newer release made it. The build logs a WARN naming it, and the newer build finds it as it left it.
- **A retired name is never reused**, as a removed feature's is not ([rule 15](../../AGENTS.md#rules)): the catalog refuses a name that is both shipped and retired. Removing a module, or a policy from one, adds its built-in policies to the list.
- **A new built-in role is created with its policies, in one transaction**: `RoleRepository::install` saves the role and attaches the built-in policies that already exist and attach to it. A new built-in policy already was created with its attachments in one (`PolicyRepository::install`).
- **A built-in policy's name belongs to one module**: `Catalog::new` fails when two modules ship the same name.
- **Startup checks the policies that admins wrote** against the current catalog, and logs a WARN naming those it no longer accepts, such as one naming an action a release renamed: a statement in them may never apply. They are left for an admin to fix.

## Consequences

- An older build can run beside a newer one, or after it, without undoing its built-ins. Rolling back still has hazards of its own: older workers send jobs of newer kinds to dead jobs ([KI-14](../product/known-issues.md)), and the older binary installs its own versions of the built-in documents, which the newer one restores.
- Removing a built-in takes one more step: listing its name. A built-in dropped without being listed stays installed, attached where it was, and the WARN names it at each start until it is listed.
- A database that an older build of this stack demoted a role in still holds an ordinary role under a built-in name, and the newer binary refuses to start until an admin deletes it, as KI-14 says.
- The lists only grow. They are short, since built-ins change rarely.
