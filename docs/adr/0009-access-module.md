# 0009. Authorize in use cases, with roles granting permissions

- Status: accepted
- Date: 2026-12-04

## Context

Use cases must decide what a caller may do: list every user, read someone else's order. Checks can live in middleware (per route), in handlers, or in use cases. Rules can be role-based or come from a policy engine (Cedar, OPA, Casbin). The caller's permissions can be looked up on each request or carried in the access token.

The module needs a name. "Authorization" is a reserved word in PostgreSQL, so a module of that name could not use it as its schema without quoting every query.

## Decision

- `shared/kernel` defines the caller, `Actor`: `Anonymous`, `User { id, grants }`, or `System` for the command line and background jobs, never built from a request. It also defines `Permission`.
- **Use cases decide.** Every use case that reads or changes data takes `&Actor` as its first argument and checks it there: `require_user`, `require(permission)`, `require_owner_or(owner, permission, not_found)`. Transports only pass the actor along. Rules then hold for REST and GraphQL alike, are unit-tested without HTTP, and can look at the data, which ownership checks need.
- **Permissions** are named `<module>.<action>` and declared as constants in the module's domain that checks them (`orders_domain::permissions::READ_ANY_ORDER`). A grant is a permission, a module wildcard (`orders.*`) or `*`.
- **Roles** are named sets of grants, defined in the access module's migrations so that changing what a role may do is reviewed like code. Users get and lose roles at run time, through the API (`access.manage`) or `bento grant-role`. The seeded roles are `admin` (`*`) and `support` (read users and orders).
- **Grants travel in the access token**, copied from `access_contracts::PermissionDirectory` when it is issued. No request looks them up.
- **Other people's data is invisible**: a user who may not see a resource gets its 404, not a 403, so nobody can probe which ids exist. Someone who may see it but not change it gets a 403.
- The module is called `access`, the other half of identity and access management.

## Consequences

- Each use case states its own rule next to its code, with tests. The risk is a use case that forgets to check: the actor parameter makes the question visible, and AGENTS.md and review guard it.
- A role change applies from the user's next access token, within its lifetime (15 minutes by default).
- Tokens grow with the number of grants. Wildcards keep them small; many fine-grained grants would call for a lookup per request instead.
- Rules beyond roles and ownership (amounts, time, relationships) are written in use cases. A policy engine could later sit behind `Actor::can` without changing callers.
- New roles need a migration.
