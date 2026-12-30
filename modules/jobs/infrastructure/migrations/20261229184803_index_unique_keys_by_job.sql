-- no-transaction
-- A claim keeps the unique keys of its jobs, and the end of a job frees its
-- own, each found by its job, and by its hash or its code. With an OR between
-- those two, Postgres would read every key that is held.
CREATE INDEX CONCURRENTLY unique_keys_job_id_idx
    ON jobs.unique_keys (job_id);
