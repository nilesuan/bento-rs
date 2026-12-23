-- The erasures of deleted users that have not finished (ADR 0094): one row
-- for each, from the deletion of the account, or the erasure's first pass
-- if the job deletes it, until the latest last pass has succeeded after a
-- first pass that has. While a row holds a user's id, no account is made
-- under it, since a pass of the erasure erases by that id; and only the
-- last pass that the row names erases.
--
-- Ids only: no name, no address. There is no foreign key: the account is
-- gone, and the row outlives it until the erasure has finished.

SET LOCAL lock_timeout = '5s';

CREATE TABLE users.erasures (
    -- The deleted user's id.
    user_id UUID PRIMARY KEY,
    -- Whether the erasure's first pass has succeeded.
    first_pass_done BOOLEAN NOT NULL DEFAULT false,
    -- The id of the last pass queued the latest, which its payload
    -- carries: none until the first pass queues one.
    latest_pass UUID
);
