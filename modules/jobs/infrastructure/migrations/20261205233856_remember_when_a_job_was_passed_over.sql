-- When a worker that does not know a job's kind, such as an older release's
-- during a rollout, first passed the job over, leaving it for one that does.
-- The job dies once workers have passed it over for a day. Null while none
-- has since its last try. A release that does not know the column leaves it
-- as it is.
--
-- A nullable column: the table is not rewritten, and the running release
-- keeps working, since it names the columns it reads and writes.
SET LOCAL lock_timeout = '5s';

ALTER TABLE jobs.jobs ADD COLUMN passed_over_at timestamptz;
