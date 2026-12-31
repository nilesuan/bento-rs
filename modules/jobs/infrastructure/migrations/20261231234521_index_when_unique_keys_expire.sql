-- no-transaction
-- Each delivery of a webhook leaves a key, which nothing takes over once it
-- has expired: an hourly sweep deletes those, the ones that expired first
-- first. Without an index it would read every key that is held.
CREATE INDEX CONCURRENTLY unique_keys_expires_at_idx
    ON jobs.unique_keys (expires_at);
