# 0024. Let groups hold users, and attach policies to groups and to users

- Status: accepted; who is a principal is widened by [0025](0025-service-accounts.md): service accounts too, which `KnownPrincipals` finds in place of `KnownUsers`
- Amended by [0028](0028-uuid-primary-keys.md): groups have UUID keys, and the tables that link them hold ids, not names
- Amended by [0032](0032-retire-built-ins-by-name.md): only a built-in policy that the code names as retired is detached and deleted; one that the code no longer ships is left as it is, and reported
- Date: 2026-12-05

## Context

[ADR 0009](0009-access-module.md) decided that users hold roles, and that policies are attached to roles. That leaves three gaps:
- **Teams.** To give a team its roles, each role is given to each person, and taken from each person who leaves.
- **Exceptions.** A policy for one person needs a role made for that person.
- **Machines.** Service accounts, which come next, should hold roles, groups and policies as users do.

AWS IAM has all three: groups of users, and policies attached to a user, a group or a role.

Alternatives:
- **Roles only.** A team becomes a role. But a team could then hold only that role's policies, not other roles, and joining a team and holding a permission would be the same thing.
- **Nested groups.** AWS IAM has none. Finding who may do something would mean walking a tree, and a cycle would have to be refused. Nothing here needs them.
- **Groups in the access token.** That would mean fewer reads, but a change would wait for the token to expire, which ADR 0009 refused for roles.

## Decision

- **Groups hold principals.** A principal is a caller that roles, groups and policies apply to: a user for now, and a service account later. A group has a name, with a role's rules, and a description. Groups do not nest, and none ships with the code.
- **Roles are given to users and to groups. Policies are attached to roles, to groups and to principals.** The policies that apply to a caller are those of every role it holds, those of its groups, and its own. It holds the roles given to it or to one of its groups, and an implicit one: `authenticated` or `anonymous`. Evaluation does not change: everything is denied unless a statement allows it, and a deny wins.
- **Principals are kept by id.** Members and the policies attached to a principal are stored by the principal's id. The module that keeps the principal owns that id, so there is no foreign key to it ([ADR 0014](0014-independent-modules.md)). `AddGroupMember` and `AttachUserPolicy` check that the user exists through `KnownUsers`, as `AssignRole` does.
- **Giving a role to a group is an action of its own.** It needs `access:AssignGroupRole` on that role, and taking it away `access:RevokeGroupRole`, as attaching a policy to a group is `access:AttachGroupPolicy`, not `access:AttachUserPolicy`. A group's role reaches every member, those who join later included, so a policy written to let someone give a role to users must not reach groups without saying so. The request carries `access:GroupName`, so a policy can name the groups. Adding a member, with `access:AddGroupMember` on the group, gives the member everything the group holds.
- **`principal:Group` is a global key.** The authorizer sets it to the caller's groups, as it sets `principal:Role`, so a request cannot forge it.
- **Decisions are still made on each request.** The authorizer reads the caller's groups, roles and policies in one query, so a change applies from the caller's next request.
- **Users see what they hold.** The built-in `AccessSelfService` lets each user list their own roles, groups and policies. `AccessReadOnlyAccess` lets its holders list everyone's.

## Consequences

- A team is managed in one place, and an exception needs no role of its own.
- To learn why a caller may do something, look in three places instead of one: its roles, its groups and its own policies. `GET /api/v1/users/{id}/roles`, `/groups` and `/policies` list each.
- The authorizer's query reads more tables on each request. Each read looks up an index, by principal id or by group name.
- A policy that is attached anywhere cannot be deleted until it is detached (`access.policy_in_use`). The exception is a built-in policy that the code dropped: `InstallBuiltIns` detaches it from every role, group and principal, then deletes it, in one transaction.
- Members and policies stay after their user is gone, as role assignments do. Nothing deletes users yet. Whatever does in future must remove the user's rows from the access module too.
- Service accounts join groups and hold policies with no new tables.
- While the previous release serves, during the rollout and after a rollback, its instances ignore groups and policies attached to users: they neither allow nor deny by them. A deny that only such an attachment holds is not enforced there. Rely on one only once no instance of the previous release serves, and after a rollback, put a deny that matters on a role.
