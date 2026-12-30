-- no-transaction
-- Each start with APP_ENCRYPTION=on looks for people whose address is still
-- readable (ADR 0184). Nobody's is by then.
CREATE INDEX CONCURRENTLY users_readable_email_idx
    ON users.users (id)
    WHERE email IS NOT NULL;
