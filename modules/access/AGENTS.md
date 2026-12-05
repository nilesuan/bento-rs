# The access module

These instructions add to [modules/AGENTS.md](../AGENTS.md) and [the root's AGENTS.md](../../AGENTS.md), whose rules apply here too. Access decides what a caller may do. Every module asks it through `kernel::Authorizer`. How policies work is in [architecture](../../docs/architecture.md#what-they-may-do).

- **Decisions follow IAM's rules** (`domain/src/evaluation.rs`):
  - everything is denied unless a statement allows it;
  - a statement that denies it wins over any that allows it;
  - `Actor::system()` is allowed everything.

  Changing any of these needs an ADR.
- **The facts about the caller come from here.** `PolicyAuthorizer` sets `principal:Id`, `principal:Role`, `principal:Group`, `request:CurrentTime` and `request:SourceIp` itself, so that no request can forge them. A module's own condition keys come from its use case.
- **A policy is checked when it is written** (`Catalog::validate`).
  - An action, resource type or condition key that no module declares is an error, not a statement that silently never applies. That matters most in a `Deny`.
  - Never loosen the catalog to accept a document. Fix the document, or declare the name in its module.
- **Resource names are URNs** (`urn:bento::orders:order/<id>`), made by each module's functions with `kernel::urn` ([ADR 0029](../../docs/adr/0029-urn-resource-names.md)).
  - In a pattern, `*` matches any run of characters, and `?` any one.
  - A variable's value, such as `${principal:Id}`, always matches literally. A key that holds a list, `principal:Role` or `principal:Group`, cannot be a variable: test it in a `Condition` with `ForAnyValue:`.
- **Built-in roles and policies come from the code.** `InstallBuiltIns` runs at startup:
  - it creates what is missing, a role or policy with its attachments in one transaction, and updates what changed;
  - it retires only what the code names, never to be reused ([ADR 0032](../../docs/adr/0032-retire-built-ins-by-name.md)): a policy in `RETIRED_BUILT_IN_POLICIES` (`server/src/modules.rs`) is detached everywhere and deleted, a role in `RETIRED_ROLES` kept as an ordinary role. A built-in it neither ships nor retires, which a newer build made, is left as it is;
  - it attaches a built-in policy to its `attach_to` roles only when it creates one of them, so a policy that an admin detached stays detached;
  - admins cannot write a policy under a built-in name (`access.built_in_policy`).
- **Changes apply from the caller's next request**, since nothing caches a decision. A cache would let a removed permission outlive its removal.
- **A principal is a user or a service account.** The module learns that one exists through its port `KnownPrincipals`, which a bridge answers from the users and identity modules. Never read their tables.
- **Lockouts are repaired from the command line**, which acts as the system: `bento attach-policy admin AdministratorAccess`, `detach-policy` and `grant-role`.
