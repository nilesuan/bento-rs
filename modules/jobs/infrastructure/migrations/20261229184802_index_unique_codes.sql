-- no-transaction
-- One job at a time holds each key of a kind (ADR 0086), by its code as by its
-- hash. The unique index on the hash stays: a release from before looks at
-- nothing else.
CREATE UNIQUE INDEX CONCURRENTLY unique_keys_kind_key_code_key
    ON jobs.unique_keys (kind, key_code);
