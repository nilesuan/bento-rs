-- Jobs that wait for a worker, and jobs that died.

CREATE TABLE jobs.jobs (
    id uuid PRIMARY KEY,
    kind text NOT NULL,
    -- What the job needs to know, as JSON, exactly as its module wrote it.
    payload text NOT NULL,
    -- When the job may next be claimed. A claim moves it to the end of the
    -- lease, so a job whose worker stops is due again then.
    run_at timestamptz NOT NULL,
    -- Claims so far, the current try included.
    attempts integer NOT NULL CHECK (attempts >= 0),
    enqueued_at timestamptz NOT NULL,
    last_error text,
    -- The trace that queued the job, as the server writes it.
    trace text,
    -- The claim that holds the job, if one does: a try ends only with the
    -- claim that started it.
    lease uuid
);

-- Claims read the due jobs, those due the longest first.
CREATE INDEX jobs_due_idx ON jobs.jobs (run_at, id);

CREATE TABLE jobs.dead_jobs (
    id uuid PRIMARY KEY,
    kind text NOT NULL,
    payload text NOT NULL,
    attempts integer NOT NULL CHECK (attempts >= 0),
    enqueued_at timestamptz NOT NULL,
    died_at timestamptz NOT NULL,
    error text NOT NULL,
    trace text
);

-- Dead jobs are listed newest first, all of them or those of one kind.
CREATE INDEX dead_jobs_died_idx ON jobs.dead_jobs (died_at, id);
CREATE INDEX dead_jobs_kind_idx ON jobs.dead_jobs (kind, died_at, id);
