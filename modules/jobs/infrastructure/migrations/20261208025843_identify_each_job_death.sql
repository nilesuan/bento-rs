-- Separate deaths of one job can have the same timestamp.
SET LOCAL lock_timeout = '5s';

ALTER TABLE jobs.dead_jobs ADD COLUMN death_id uuid;
