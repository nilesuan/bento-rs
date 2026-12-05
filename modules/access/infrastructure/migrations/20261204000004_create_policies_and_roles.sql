-- Policies, the roles they are attached to, and who holds those roles.
--
-- No rows are inserted here: the access module installs the built-in roles
-- and policies at startup, from the code, through the same repositories
-- the API uses (InstallBuiltIns). Postgres and the in-memory store get them
-- the same way.
--
-- Each table's primary key is a UUID (ADR 0028). Admins and policies name
-- roles and policies, so each name is unique beside it, and the tables that
-- link them hold their ids.

CREATE TABLE access.policies (
    -- Made by the domain: a version 7 UUID, or, for a built-in policy, one
    -- derived from its name, so that instances installing it at once agree.
    id UUID PRIMARY KEY,
    name TEXT NOT NULL UNIQUE CHECK (name ~ '^[A-Za-z0-9+=,.@_-]{1,128}$'),
    description TEXT NOT NULL,
    -- The document in canonical form. JSON, not JSONB: JSONB would reorder
    -- the keys, and the order of statements and conditions is kept as written.
    document JSON NOT NULL,
    -- Shipped with the code: kept in step with it, and read-only in the API.
    built_in BOOLEAN NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);

CREATE TABLE access.roles (
    -- As a policy's.
    id UUID PRIMARY KEY,
    name TEXT NOT NULL UNIQUE CHECK (name ~ '^[a-z][a-z0-9_]{0,62}$'),
    description TEXT NOT NULL,
    built_in BOOLEAN NOT NULL
);

CREATE TABLE access.role_policies (
    role_id UUID NOT NULL REFERENCES access.roles (id) ON DELETE CASCADE,
    -- No cascade: a policy that is attached to a role cannot be deleted.
    policy_id UUID NOT NULL REFERENCES access.policies (id),
    attached_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (role_id, policy_id)
);

CREATE INDEX role_policies_policy_id_idx ON access.role_policies (policy_id);

CREATE TABLE access.role_assignments (
    -- A user's or a service account's id. No foreign key: modules own their
    -- data, and the access module checks that the principal exists through
    -- a port.
    principal_id UUID NOT NULL,
    role_id UUID NOT NULL REFERENCES access.roles (id) ON DELETE CASCADE,
    assigned_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (principal_id, role_id)
);

CREATE INDEX role_assignments_role_id_idx ON access.role_assignments (role_id);
