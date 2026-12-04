-- Roles, and who holds them. Roles are defined here, in migrations, so a
-- change to what a role may do is reviewed like code. Assignments are data.
CREATE TABLE access.roles (
    name TEXT PRIMARY KEY CHECK (name ~ '^[a-z][a-z0-9_]{0,62}$'),
    description TEXT NOT NULL,
    -- Permission names (`users.list`) or wildcards (`orders.*`, `*`).
    grants TEXT[] NOT NULL
);

CREATE TABLE access.role_assignments (
    -- A users-module id. No foreign key: modules own their data, and the
    -- access module checks that the user exists through the users contract.
    user_id UUID NOT NULL,
    role TEXT NOT NULL REFERENCES access.roles (name),
    assigned_at TIMESTAMPTZ NOT NULL,
    PRIMARY KEY (user_id, role)
);

-- Keep in step with `default_roles()` in src/memory.rs; a test compares them.
INSERT INTO access.roles (name, description, grants) VALUES
    ('admin', 'Can do everything.', ARRAY['*']),
    ('support', 'Can look up any user and any order.', ARRAY['users.list', 'users.read_any', 'orders.read_any']);
