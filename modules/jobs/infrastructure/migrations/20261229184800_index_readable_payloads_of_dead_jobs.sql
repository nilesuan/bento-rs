-- no-transaction
-- As jobs_readable_payload_idx, for dead jobs.
CREATE INDEX CONCURRENTLY dead_jobs_readable_payload_idx
    ON jobs.dead_jobs (id)
    WHERE payload IS NOT NULL;
