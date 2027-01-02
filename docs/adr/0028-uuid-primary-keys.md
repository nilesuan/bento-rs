# 0028. Every table's primary key is made of UUIDs

- Status: accepted
- Date: 2026-12-05
- Amends [0005](0005-postgres-schema-per-module.md), [0024](0024-groups-and-policies-on-users.md) and [0025](0025-service-accounts.md)
- Amended by [0223](0223-read-each-layer-within-its-own-rows.md): what somebody holds in a tenant, and what its admin made of a built-in role, have a UUIDv8 made of two ids

## Context

The domain already gave UUIDs, made with `Uuid::now_v7()` ([conventions](../conventions.md#domain-modelling)), to users, orders, files, notifications, jobs, service accounts and client secrets, and their tables used them as keys. Other tables were keyed by what callers look them up by:
- access's policies, roles and groups by their names, and the tables that link them by pairs of names;
- identity's refresh and one-time tokens by their hashes, and a provider's users by issuer and subject;
- features' rollouts by the feature's name.

A key that is also a name cannot change unless every row that refers to it changes too, so a role could never be renamed. Keys of different kinds also make each table differ in how it is joined, indexed and read. The Maintainer asked that every primary key be a UUID.

## Decision

- **Every table's primary key is made of UUIDs.**
  - A table of entities has `id UUID PRIMARY KEY`, a version 7 UUID.
    - The domain makes it for an entity it shows. Roles, policies and groups now have `RoleId`, `PolicyId` and `GroupId`, which the API returns as `id`.
    - The adapter makes it for a row that the domain finds another way and never shows: a token, found by its hash; a provider's user, found by issuer and subject; a rollout, found by its feature.
  - A table that links two others is keyed by the pair of their ids, such as `PRIMARY KEY (role_id, policy_id)`, and refers to them by id.
  - `identity.credentials` keeps `user_id` as its key: it is a UUID, one row per user.
- **What callers look a row up by stays beside the key, `NOT NULL UNIQUE`**: names, hashes, an issuer and subject, a feature's name.
  - Routes, policies and resource names (`access:role/<name>`) still name roles, policies and groups.
  - A name is the same in every environment, so a policy written in one works in another.
- **A built-in role's or policy's id comes from its name**: a version 8 UUID from a SHA-256 hash. Instances that start at the same moment install a built-in under the same id, and a built-in has the same id everywhere.
- **A name has one id.** Saving a role, a policy or a group under a name that another id holds changes nothing, and fails with 409 `access.changed_concurrently`. That happens when two requests create the same name at once. The one that fails can try again, and then updates.
- **`access.role_assignments.user_id` becomes `principal_id`**, as in the tables that [ADR 0024](0024-groups-and-policies-on-users.md) added, since its table is rewritten anyway ([ADR 0027](0027-merged-means-on-the-default-branch.md)).
- **`cargo xtask migrations` enforces it.** It refuses a new table whose primary key holds a column that is not a UUID, or that has no primary key.

## Consequences

- The access, identity and features migrations were rewritten in place, with no further migrations to convert them, since none of them is on `main` ([ADR 0027](0027-merged-means-on-the-default-branch.md)). A database that ran them before refuses them: reset those three schemas.
- A role, a policy or a group can be renamed later by changing one row.
- The ports still take names. Each Postgres statement finds the ids of the names it is given, so a link to a name that is gone fails as before, with `access.unknown_role`, `access.unknown_policy` or `access.unknown_group`.
- Responses for roles, policies and groups carry `id`, one more field.
- A table that needs a key of another type needs a decision that amends this one. A partitioned table is an example, since its key must hold the partition column.
