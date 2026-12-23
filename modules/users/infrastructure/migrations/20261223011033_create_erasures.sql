-- The erasures of deleted users (ADR 0094): one row for each, from the
-- request that deletes the account, before it queues the erasure's first
-- pass, or from the first pass of an earlier release's deletion. The
-- latest last pass ends it once it has succeeded after a first pass that
-- has, and the row stays, ended, for as long as a try of a pass that began
-- before then may still run; the retention sweep then deletes it. While a
-- row holds a user's id, and for that long after it ended, no account is
-- made under the id, since a pass of the erasure erases by that id; and
-- only the passes of the erasure that the row names erase, while it has
-- not ended: its first pass, and the last pass that the row names. A last
-- pass that the earlier release queued, which names none, ends it only if
-- the row names none and the erasure began before that pass was due.
--
-- Ids and times only: no name, no address. There is no foreign key: the
-- account is gone, and the row outlives it until the sweep deletes it.

SET LOCAL lock_timeout = '5s';

CREATE TABLE users.erasures (
    -- The deleted user's id.
    user_id UUID PRIMARY KEY,
    -- The erasure's id, a UUIDv7, which its first pass carries: a pass of
    -- an erasure that has finished, or of another, erases nothing.
    erasure_id UUID NOT NULL,
    -- Whether the erasure's first pass has succeeded.
    first_pass_done BOOLEAN NOT NULL DEFAULT false,
    -- The id of the last pass queued the latest, which its payload
    -- carries: none until the first pass queues one.
    latest_pass UUID,
    -- When the erasure began, by the clock of the instance that noted it,
    -- as a last pass's payload holds when it was due: a last pass that the
    -- earlier release queued ends only an erasure that began before then.
    begun_at TIMESTAMPTZ NOT NULL,
    -- When the erasure ended, by the database's clock: null while it goes
    -- on. The id stays refused for a while after, and the row is deleted
    -- once that has passed.
    ended_at TIMESTAMPTZ
);
