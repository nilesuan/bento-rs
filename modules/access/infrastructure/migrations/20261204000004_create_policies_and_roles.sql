-- Policies, the roles they are attached to, and who holds those roles.
--
-- No rows are inserted here: the access module installs the built-in roles
-- and policies at startup, from the code, through the same repositories
-- the API uses (InstallBuiltIns). Postgres and the in-memory store get them
-- the same way.

CREATE TABLE access.policies (
    name TEXT PRIMARY KEY CHECK (name ~ '^[A-Za-z0-9+=,.@_-]{1,128}$'),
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
    name TEXT PRIMARY KEY CHECK (name ~ '^[a-z][a-z0-9_]{0,62}$'),
    description TEXT NOT NULL,
    built_in BOOLEAN NOT NULL
);

CREATE TABLE access.role_policies (
    role TEXT NOT NULL REFERENCES access.roles (name) ON DELETE CASCADE,
    -- No cascade: a policy that is attached to a role cannot be deleted.
    policy TEXT NOT NULL REFERENCES access.policies (name),
    attached_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (role, policy)
);

CREATE INDEX role_policies_policy_idx ON access.role_policies (policy);

CREATE TABLE access.role_assignments (
    -- A users-module id. No foreign key: modules own their data, and the
    -- access module checks that the user exists through the users contract.
    user_id UUID NOT NULL,
    role TEXT NOT NULL REFERENCES access.roles (name) ON DELETE CASCADE,
    assigned_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (user_id, role)
);

CREATE INDEX role_assignments_role_idx ON access.role_assignments (role);
