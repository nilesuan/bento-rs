-- The access tokens that are refused before they expire, where the module
-- has no cache server (ADR 0231): those of a session that ended, of a client
-- secret that was revoked, and of a user or a service account that was
-- deleted. Every instance reads it with each token.
--
-- Unlogged: a sign-out waits for no disk and no replica, and Postgres
-- empties the table whenever it may have lost the last of its rows, as after
-- a crash, and on a replica that takes over. The row that says when the list
-- began goes with the others, so the list then begins again, and refuses
-- every token issued before. So keep both in this one table.
--
-- To have it begin again by hand, delete what is in it.

CREATE UNLOGGED TABLE identity.revoked_tokens (
    -- The session, the client secret, the user or the service account whose
    -- tokens are refused. Or all zeros, in the row that says when the list
    -- began.
    id UUID PRIMARY KEY,
    -- Until when they are refused, by this server's clock: every token that
    -- the row is for has expired by then. The row of zeros counts until then.
    expires_at TIMESTAMPTZ NOT NULL,

    -- The rest is in the row of zeros alone.

    -- The second that the list began in, since the epoch, by the clock of the
    -- instance that began it: a token issued in it, or before, is refused.
    began BIGINT,
    -- When the Postgres server that the list began on had started. The row
    -- counts on no other server, nor on this one once it has started again:
    -- the rows may be those of a backup.
    server_started_at TIMESTAMPTZ,
    -- The database that the row was written in: its number, pg_database.oid.
    -- A copy of it on the same server, made with CREATE DATABASE … TEMPLATE,
    -- has the row as it was, and nothing that was listed since.
    written_in BIGINT,
    -- The transaction that wrote the row, which Postgres keeps with it too
    -- (xmin). The two differ where the row was put back, as from a dump.
    written_by XID,

    CONSTRAINT revoked_tokens_began CHECK (
        CASE id
            WHEN '00000000-0000-0000-0000-000000000000' THEN
                began IS NOT NULL
                AND server_started_at IS NOT NULL
                AND written_in IS NOT NULL
                AND written_by IS NOT NULL
            ELSE
                began IS NULL
                AND server_started_at IS NULL
                AND written_in IS NULL
                AND written_by IS NULL
        END
    )
);

-- The sweep.
CREATE INDEX revoked_tokens_expires_at_idx ON identity.revoked_tokens (expires_at);
