-- no-transaction
-- People are found by it, and no address gets two accounts under one version
-- of the key (ADR 0184). `users_email_key` stays beside it: a release from
-- before looks at nothing else.
CREATE UNIQUE INDEX CONCURRENTLY users_email_fingerprint_key
    ON users.users (email_fingerprint);
