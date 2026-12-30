-- The users and service accounts that were given something. The signature of
-- each covers the lists of its roles, groups and policies, in
-- role_assignments, group_members and principal_policies: so whoever can
-- change the database can neither give one more nor take one away (ADR 0182).
-- A signature covers one row and what hangs on it, and these had no row.
--
-- The id comes from the module that keeps the principal, so there is no
-- foreign key to it (AGENTS.md, rule 4). The links need no foreign key to
-- this table: the running release adds some, and knows nothing of it.
CREATE TABLE access.principals (
    id UUID PRIMARY KEY,
    -- The version of the module's key that signed the row, or 0 where
    -- APP_ENCRYPTION was `off`. Rows from before have none.
    key_version INTEGER,
    signature BYTEA
);

INSERT INTO access.principals (id)
SELECT principal_id FROM access.role_assignments
UNION SELECT principal_id FROM access.group_members
UNION SELECT principal_id FROM access.principal_policies;

-- Each start with APP_ENCRYPTION=on looks for rows that are not signed, and a
-- change of the module's key for those that its new version has not signed.
CREATE INDEX principals_key_version_idx ON access.principals (key_version);
