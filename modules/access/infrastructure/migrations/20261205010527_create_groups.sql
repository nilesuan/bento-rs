-- Groups, their members, and the roles and policies given to them; and
-- policies attached to a principal itself.
--
-- A principal is a caller that roles, groups and policies apply to: a user,
-- for now. Its id comes from the module that keeps it, so there is no
-- foreign key to it: modules own their data (AGENTS.md, rule 4). The
-- access module checks that the principal exists through a port.

-- The foreign keys to access.roles and access.policies lock those tables
-- against writes until the migration ends.
SET LOCAL lock_timeout = '5s';

CREATE TABLE access.groups (
    name TEXT PRIMARY KEY CHECK (name ~ '^[a-z][a-z0-9_]{0,62}$'),
    description TEXT NOT NULL
);

CREATE TABLE access.group_members (
    group_name TEXT NOT NULL REFERENCES access.groups (name) ON DELETE CASCADE,
    principal_id UUID NOT NULL,
    added_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (group_name, principal_id)
);

-- A group's members, listed a page at a time, the most recently added first.
CREATE INDEX group_members_group_name_added_at_idx
    ON access.group_members (group_name, added_at, principal_id);
-- A caller's groups, read on every request.
CREATE INDEX group_members_principal_id_idx ON access.group_members (principal_id);

CREATE TABLE access.group_roles (
    group_name TEXT NOT NULL REFERENCES access.groups (name) ON DELETE CASCADE,
    role TEXT NOT NULL REFERENCES access.roles (name) ON DELETE CASCADE,
    assigned_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (group_name, role)
);

CREATE INDEX group_roles_role_idx ON access.group_roles (role);

CREATE TABLE access.group_policies (
    group_name TEXT NOT NULL REFERENCES access.groups (name) ON DELETE CASCADE,
    -- No cascade: a policy that is attached cannot be deleted.
    policy TEXT NOT NULL REFERENCES access.policies (name),
    attached_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (group_name, policy)
);

CREATE INDEX group_policies_policy_idx ON access.group_policies (policy);

CREATE TABLE access.principal_policies (
    principal_id UUID NOT NULL,
    policy TEXT NOT NULL REFERENCES access.policies (name),
    attached_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (principal_id, policy)
);

CREATE INDEX principal_policies_policy_idx ON access.principal_policies (policy);
