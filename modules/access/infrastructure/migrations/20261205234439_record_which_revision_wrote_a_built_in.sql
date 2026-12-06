-- The revision of the built-in roles and policies whose code last wrote a
-- row (ADR 0040). A build leaves a row that a later revision wrote as it
-- is, so that an older release, during a rollout or after a rollback, does
-- not put its own versions back. A role that a revision retired keeps it.
-- Null for what admins made, and for rows written before revisions were
-- recorded, which any revision may bring in step.
--
-- Nullable columns: the tables are not rewritten, and the running release
-- keeps working, since it names the columns it reads and writes.
SET LOCAL lock_timeout = '5s';

ALTER TABLE access.policies ADD COLUMN built_in_revision integer;
ALTER TABLE access.roles ADD COLUMN built_in_revision integer;
