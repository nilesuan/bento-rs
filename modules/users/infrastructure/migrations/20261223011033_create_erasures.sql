-- The erasures of deleted users that have not finished (ADR 0094): one row
-- for each, from the request that deletes the account, before it queues
-- the erasure's first pass, or from the first pass of an earlier release's
-- deletion, until the latest last pass has succeeded after a first pass
-- that has. While a row holds a user's id, no account is made under it,
-- since a pass of the erasure erases by that id; and only the passes of
-- the erasure that the row names erase: its first pass, and the last pass
-- that the row names.
--
-- Ids only: no name, no address. There is no foreign key: the account is
-- gone, and the row outlives it until the erasure has finished.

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
    latest_pass UUID
);
