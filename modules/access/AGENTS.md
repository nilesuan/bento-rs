# The access module

These instructions add to [modules/AGENTS.md](../AGENTS.md) and [the root's AGENTS.md](../../AGENTS.md), whose rules apply here too. Access decides what a caller may do. How policies work is in [architecture](../../docs/architecture.md#what-they-may-do).

- **Decisions follow IAM's rules** (`domain/src/evaluation.rs`):
  - everything is denied unless a statement allows it, and one that denies it wins;
  - a variable that the request has no value for, such as `${principal:Id}` for an anonymous caller, matches nothing in a `Deny`, and an `Allow` that uses it never applies, which is stricter than IAM (ADR 0140);
  - `Actor::system()` is allowed everything;
  - with `ACCESS_ADMINS` set, nobody else gets what allows every action, or one marked `decides_access()` (ADR 0183).

  Changing any of these needs an ADR.
- **The facts about the caller come from here.** `PolicyAuthorizer` sets `principal:Id`, `principal:Role`, `principal:Group`, `principal:Tenant`, `request:CurrentTime` and `request:SourceIp` itself, so no request can forge them. A module's own condition keys come from its use case.
- **In a [tenant](../../docs/architecture.md#tenants) two layers of policies decide** (`domain/src/layers.rs`, proved): its own and the deployment's, each read within its own rows, never across tenants ([ADR 0223](../../docs/adr/0223-read-each-layer-within-its-own-rows.md)). What ships holds there by the code (`Shipped`), with no row until an admin changes it.
- **`framework` makes the authorizer**, a `PolicyAuthorizer` inside one that counts denials (ADR 0133).
- **A policy is checked when it is written** (`Catalog::validate`).
  - An action, resource type or condition key that no module declares is an error, not a statement that never applies.
  - Never loosen the catalog: fix the document, or declare the name in its module.
- **Resource names are URNs** (`urn:bento::orders:order/<id>`).
  - In a pattern, `*` matches any run of characters, and `?` any one. `glob` is proved to do that and no more.
  - A variable's value, such as `${principal:Id}`, always matches literally. `principal:Role` and `principal:Group` hold lists, so neither can be a variable.
- **Built-in roles and policies come from the code.** `InstallBuiltIns` runs at startup:
  - it creates what is new, with its attachments in one transaction, and updates what changed; of those deleted with SQL, as the records tell, a policy comes back unattached, a role not at all;
  - servers may start at once, so a start writes with `install`, `sync` and `retire`, never `save`: each is refused, or does nothing, once what was read has changed, and the start reads it again (ADR 0122);
  - it retires only what the code names, never to be reused ([ADR 0032](../../docs/adr/0032-retire-built-ins-by-name.md)): a policy that its module's `retired_policies` lists, or `Bento::retired_policies` for a module that is gone, is detached everywhere and deleted, a role in `RETIRED_ROLES` kept as an ordinary one. What it neither ships nor retires, or a later revision of its module wrote, stays;
  - it attaches a built-in policy to its `attach_to` roles only when it creates one of them, so what an admin detached stays detached;
  - admins cannot write a policy or a role under a built-in name (`access.built_in_*`).
- **Changes apply from the caller's next request.** Never cache a decision: it could outlive a permission.
- **Every change is recorded** ([ADR 0041](../../docs/adr/0041-record-changes-to-who-may-do-what.md)): each write saves the use case's `kernel::Change` in its transaction, or returns `false` and saves none. In Postgres it goes through `Edit`, which locks, checks and signs the rows: [no others count](../../docs/architecture.md#what-they-may-do).
- **A principal is a user or a service account**, known through the port `KnownPrincipals`, which a bridge answers.
- **Lockouts are repaired from the command line**: `attach-policy admin AdministratorAccess` (`--tenant <id>` first for one tenant's), `detach-policy`, `grant-role` and `clear-grants`.
