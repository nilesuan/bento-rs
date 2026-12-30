-- The signature of a role covers its row and the list of its policies, in
-- role_policies: whoever can change the database can neither swap the names of
-- two roles nor give one a policy (ADR 0182).
SET LOCAL lock_timeout = '5s';
ALTER TABLE access.roles
    -- The version of the module's key that signed the row, or 0 where
    -- APP_ENCRYPTION was `off`. Rows from before have none.
    ADD COLUMN key_version INTEGER,
    ADD COLUMN signature BYTEA;
