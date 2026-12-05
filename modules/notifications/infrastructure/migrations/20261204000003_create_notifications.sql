-- The notifications module's outbox. Other modules queue messages here; a
-- background worker delivers them and records each attempt.
CREATE TABLE notifications.notifications (
    id UUID PRIMARY KEY,
    channel TEXT NOT NULL CHECK (channel IN ('email')),
    recipient TEXT NOT NULL,
    -- Only emails have a subject.
    subject TEXT,
    body TEXT NOT NULL,
    status TEXT NOT NULL CHECK (status IN ('pending', 'sent', 'failed')),
    attempts INTEGER NOT NULL CHECK (attempts >= 0),
    last_error TEXT,
    created_at TIMESTAMPTZ NOT NULL,
    -- When a pending notification may next be tried. Claiming a notification
    -- moves this forward, which leases it to one worker.
    next_attempt_at TIMESTAMPTZ NOT NULL,
    sent_at TIMESTAMPTZ
);

-- The worker's query: pending notifications that are due, oldest first.
CREATE INDEX notifications_due_idx
    ON notifications.notifications (next_attempt_at)
    WHERE status = 'pending';
