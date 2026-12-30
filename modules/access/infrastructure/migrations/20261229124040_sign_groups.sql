-- The signature of a group covers its row and the lists of its roles and
-- policies, in group_roles and group_policies. Its members are signed with
-- each of them, on access.principals (ADR 0182).
SET LOCAL lock_timeout = '5s';
ALTER TABLE access.groups
    -- The version of the module's key that signed the row, or 0 where
    -- APP_ENCRYPTION was `off`. Rows from before have none.
    ADD COLUMN key_version INTEGER,
    ADD COLUMN signature BYTEA;
