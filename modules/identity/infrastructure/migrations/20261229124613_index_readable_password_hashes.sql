-- no-transaction
-- Each start with APP_ENCRYPTION=on looks for hashes of passwords that are
-- readable, and not encrypted as well (ADR 0182). With `on`, none is written
-- readable, so this stays small.
CREATE INDEX CONCURRENTLY credentials_readable_password_hash_idx
    ON identity.credentials (user_id)
    WHERE password_hash <> '';
