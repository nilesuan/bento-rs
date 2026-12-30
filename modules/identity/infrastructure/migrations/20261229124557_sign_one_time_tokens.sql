-- A link in an email counts only as the server made it: whoever changes the
-- table cannot add one that resets somebody's password (ADR 0182).
SET LOCAL lock_timeout = '5s';
ALTER TABLE identity.one_time_tokens
    -- The version of the module's key that signed the row, or 0 where it has
    -- no signature. Rows from before have none.
    ADD COLUMN key_version INTEGER,
    ADD COLUMN signature BYTEA;
