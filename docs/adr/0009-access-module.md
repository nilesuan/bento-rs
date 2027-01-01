# 0009. Authorize in use cases, with IAM-style policies

- Status: accepted; who holds roles and policies is widened by [0024](0024-groups-and-policies-on-users.md) and [0025](0025-service-accounts.md)
- Date: 2026-12-04
- Amended by [0029](0029-urn-resource-names.md): resources are named by URNs, `urn:bento::orders:order/<id>`
- Amended by [0032](0032-retire-built-ins-by-name.md): a build retires only the built-ins it names as retired, and leaves those it does not know
- Amended by [0033](0033-who-authorizes.md): a use case asks before it returns or changes anything, and identity's flows that prove who is calling take no actor
- Amended by [0100](0100-give-a-role-by-the-users-id-never-by-an-address.md): `bento grant-role` takes the user's id, and refuses an address
- Amended by [0129](0129-let-seed-act-as-the-users-it-creates.md): the command line acts as the system, or as a user that it has just created
- Amended by [0140](0140-follow-iam-in-a-deny-whose-variable-has-no-value.md): what a statement does when the request has no value for its variable
- Amended by [0183](0183-list-who-may-be-an-admin-in-the-settings.md): where `ACCESS_ADMINS` lists who may be an admin, policies give an admin's power to nobody else
- Amended by [0221](0221-give-each-tenant-policies-of-its-own.md): once tenants are on, two layers of policies decide, the deployment's and the tenant's

## Context

Use cases must decide what a caller may do: list every user, read someone else's order, cancel an order over a certain amount. The rules should say **who** may do **what** to **which resources**, optionally **under which conditions** (whose order it is, its status, the time, the caller's address), and deny everything else. Admins must be able to change them at run time, without a deploy, and the language should be one that people and agents already know.

Checks can live in middleware (per route), in handlers, or in use cases. Rules can be role-based, come from a policy engine (Cedar, OPA, Casbin), or follow AWS IAM, whose JSON policy grammar is widely known. A first draft of this module had roles grant permission strings (`orders.read_any`) carried in the access token. That draft never shipped: it could not express conditions or rules about one resource, and a role change waited for the token to expire.

The module needs a name. "Authorization" is a reserved word in PostgreSQL, so a module of that name could not use it as its schema without quoting every query.

## Decision

- **Use cases decide, through a port in the kernel.** `shared/kernel` defines the caller, `Actor` (anonymous, a user, or the system; with the address it called from), and `Authorizer`, the port that decides. Every use case that reads or changes data takes `&Actor` first and asks the authorizer before anything else: `authorize` (a 401 for anonymous callers, a 403 for others), or `authorize_or_hide` for someone's data, which turns the 403 into the resource's own 404, so nobody can probe which ids exist. Transports only pass the actor along. Rules then hold for REST and GraphQL alike and can look at the data. Modules depend on the kernel's port only; the access module implements it (`PolicyAuthorizer`), and `server` hands it to every module.
- **Requests and policies use the IAM vocabulary.** A request is an action (`orders:CancelOrder`) on a resource (`orders:order/<id>`) with facts, the condition keys (`orders:CustomerId`, `orders:Status`). Policies are IAM JSON documents: `Version`, `Statement`, `Sid`, `Effect`, `Action`/`NotAction`, `Resource`/`NotResource` and `Condition`, with wildcards, the String, Numeric, Date, Bool, IP address and Null operators, `ForAnyValue:`/`ForAllValues:`, `…IfExists`, and variables such as `${principal:Id}`. `Principal` is refused: a policy applies to the roles it is attached to.
- **Evaluation follows IAM.** Everything is denied unless a statement allows it, and a statement that denies it wins over any that allows it. The system actor (command line, background jobs) is allowed everything and is never built from a request.
- **Global condition keys cannot be forged.** `principal:Id`, `principal:Role`, `request:CurrentTime` and `request:SourceIp` come from the authorizer, never from a use case's request.
- **Modules declare what they can be asked.** Each module's domain has `authorization.rs`: its actions, resource types and condition keys, and the policies it ships, as JSON files in `domain/policies/` (`MODULE_ACCESS`). The access module checks every policy against these declarations when it is written, so a misspelt action or key is a 422, not a statement that silently never applies.
- **Users hold roles; policies are attached to roles.** Every signed-in user also holds `authenticated`, and every caller without a token `anonymous`: these implicit roles cannot be given or taken. `admin` gets `AdministratorAccess` (everything); `support` gets the read-only policies of `users` and `orders`.
- **Built-ins come from the code.** Built-in roles and policies are installed at startup: created when they are new, updated when the code changes them, detached and deleted when the code drops them. The API refuses to change them. A role's other policies, and the roles and policies that admins create, live in the database.
- **Decisions are made on each request.** The access token says who the caller is, not what they may do. The authorizer reads the caller's roles and policies when it decides, so changes apply from the next request.
- **The command line is the way in, and back.** `bento grant-role <email> admin` makes the first admin. `bento attach-policy` and `bento detach-policy` repair a lockout, such as `AdministratorAccess` detached from `admin`.
- The module is called `access`, the other half of identity and access management.

## Consequences

- Each use case states its rule next to its code, with tests that use `kernel::testing::FakeAuthorizer`. The risk is a use case that forgets to ask: the `&Actor` parameter makes the question visible, and AGENTS.md and review guard it.
- Admins can grant and restrict access without a deploy, down to one resource or condition, and revoking access does not wait for tokens to expire.
- Every authorized call reads the caller's policies: one indexed query. A cache can be put in front of `PolicySource` later, without touching use cases.
- Admins can lock themselves out with a `Deny`; the command line is the way back.
- The grammar is a subset of IAM. Documents written for AWS need their actions and resources rewritten, and their `Principal` removed.
- A new module registers its `MODULE_ACCESS` in `server::modules::catalog()`; otherwise policies that name its actions are refused.
