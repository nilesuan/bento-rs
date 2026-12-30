-- no-transaction
-- As jobs_key_version_idx, for dead jobs.
CREATE INDEX CONCURRENTLY dead_jobs_key_version_idx
    ON jobs.dead_jobs (key_version);
