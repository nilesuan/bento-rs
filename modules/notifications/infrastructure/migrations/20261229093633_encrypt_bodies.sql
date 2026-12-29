-- An email's body may hold a link that signs someone in, so it is encrypted
-- until the email is sent (ADR 0180). `body` then stays empty, unless
-- APP_ENCRYPTION is `both` or `off`.
SET LOCAL lock_timeout = '5s';
ALTER TABLE notifications.notifications
    ADD COLUMN encrypted_body BYTEA,
    -- The version of the module's key that encrypted the row's values, or 0
    -- where they are readable. Rows from before have none.
    ADD COLUMN key_version INTEGER;
