-- no-transaction
-- As users_readable_email_idx, for a name.
CREATE INDEX CONCURRENTLY users_readable_name_idx
    ON users.users (id)
    WHERE name IS NOT NULL;
