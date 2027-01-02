-- How far each schedule has come (ADR 0225), whatever queue its jobs wait in:
-- the instance that claims a schedule's row queues the job of a time that has
-- come, so that a time gets one job however many instances look at it. The row
-- also says which run goes, so that no second one begins beside it.
--
-- Only the expand step: a new table, which the running release does not know.
SET LOCAL lock_timeout = '5s';

CREATE TABLE jobs.schedules (
    id UUID PRIMARY KEY,
    -- A schedule goes by the name of its kind of job.
    kind TEXT NOT NULL UNIQUE,
    -- Each of its times until this one has had its job, was left out while
    -- the job before still ran, or passed while the schedule was off. It
    -- never goes back.
    done_until TIMESTAMPTZ NOT NULL,
    -- When its last job was queued: null for one that is off.
    queued_at TIMESTAMPTZ,
    -- Who is queuing a job for it, and when another may, should they have
    -- stopped: a minute later (jobs_domain::QUEUING_HOLD).
    claimed_by UUID,
    claimed_until TIMESTAMPTZ,
    -- The last of the jobs it queued that began, and until which time that one
    -- stands for all of them: another for a time until then is dropped.
    begun_by UUID,
    begun_until TIMESTAMPTZ,
    -- The run that goes now, and when another may begin, should its worker
    -- have stopped.
    run UUID,
    run_until TIMESTAMPTZ,
    CONSTRAINT schedules_claim_whole CHECK ((claimed_by IS NULL) = (claimed_until IS NULL)),
    CONSTRAINT schedules_begun_whole CHECK ((begun_by IS NULL) = (begun_until IS NULL)),
    CONSTRAINT schedules_run_whole CHECK ((run IS NULL) = (run_until IS NULL))
);
