-- Groups, their members, and the roles and policies given to them; and
-- policies attached to a principal itself.
--
-- A principal is a caller that roles, groups and policies apply to: a user
-- or a service account. Its id comes from the module that keeps it, so
-- there is no foreign key to it: modules own their data (AGENTS.md, rule
-- 4). The access module checks that the principal exists through a port.

-- The foreign keys to access.roles and access.policies lock those tables
-- against writes until the migration ends.
SET LOCAL lock_timeout = '5s';

CREATE TABLE access.groups (
    -- Made by the domain: a version 7 UUID (ADR 0028).
    id UUID PRIMARY KEY,
    name TEXT NOT NULL UNIQUE CHECK (name ~ '^[a-z][a-z0-9_]{0,62}$'),
    description TEXT NOT NULL
);

CREATE TABLE access.group_members (
    group_id UUID NOT NULL REFERENCES access.groups (id) ON DELETE CASCADE,
    principal_id UUID NOT NULL,
    added_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (group_id, principal_id)
);

-- A group's members, listed a page at a time, the most recently added first.
CREATE INDEX group_members_group_id_added_at_idx
    ON access.group_members (group_id, added_at, principal_id);
-- A caller's groups, read on every request.
CREATE INDEX group_members_principal_id_idx ON access.group_members (principal_id);

CREATE TABLE access.group_roles (
    group_id UUID NOT NULL REFERENCES access.groups (id) ON DELETE CASCADE,
    role_id UUID NOT NULL REFERENCES access.roles (id) ON DELETE CASCADE,
    assigned_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (group_id, role_id)
);

CREATE INDEX group_roles_role_id_idx ON access.group_roles (role_id);

CREATE TABLE access.group_policies (
    group_id UUID NOT NULL REFERENCES access.groups (id) ON DELETE CASCADE,
    -- No cascade: a policy that is attached cannot be deleted.
    policy_id UUID NOT NULL REFERENCES access.policies (id),
    attached_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (group_id, policy_id)
);

CREATE INDEX group_policies_policy_id_idx ON access.group_policies (policy_id);

CREATE TABLE access.principal_policies (
    principal_id UUID NOT NULL,
    policy_id UUID NOT NULL REFERENCES access.policies (id),
    attached_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (principal_id, policy_id)
);

CREATE INDEX principal_policies_policy_id_idx ON access.principal_policies (policy_id);
