-- An email's body may hold a link that signs someone in, so it is encrypted
-- until the email is sent (ADR 0180). `body` then stays empty, unless
-- APP_ENCRYPTION is `both` or `off`.
SET LOCAL lock_timeout = '5s';
ALTER TABLE notifications.notifications
    ADD COLUMN encrypted_body BYTEA,
    -- The version of the module's key that encrypted the row's values, or 0
    -- where they are readable. Rows from before have none.
    ADD COLUMN key_version INTEGER;

-- An email whose text is encrypted alone is on a channel of its own. A
-- release from before, which would find no text in it and send it without
-- one, leaves the channels alone that it does not know.
-- safe: the constraint that takes its place lets through all that it did
ALTER TABLE notifications.notifications
    DROP CONSTRAINT notifications_channel_check,
    ADD CONSTRAINT notifications_channel_check
        CHECK (channel IN ('email', 'encrypted_email')) NOT VALID;
