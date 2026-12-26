-- The apps that people let into their accounts (ADR 0165). An app's tokens
-- are in identity.refresh_tokens, as those of a session of the person's
-- own, the code that starts it among them. So whatever ends their sessions
-- ends the connection: it goes on while a token of its session is there
-- that is neither revoked nor expired.
--
-- A row is kept once its connection has ended, until the sweep of expired
-- tokens deletes it. No foreign key to identity.credentials, which the
-- erasure of a user deletes in another transaction: a row that an erasure by
-- an earlier release leaves goes with the sweep, and lists for nobody.

CREATE TABLE identity.connected_apps (
    -- Its session's: identity.refresh_tokens (session_id). Made by the
    -- domain: a version 7 UUID (ADR 0028).
    id UUID PRIMARY KEY,
    user_id UUID NOT NULL,
    -- The address of the app's document, which says who it is: the OAuth
    -- client id.
    address TEXT NOT NULL,
    -- What the app called itself as it was let in, which nothing proves.
    name TEXT,
    -- What the app's tokens are for: the OAuth resource.
    resource TEXT NOT NULL,
    -- Where the code went: the OAuth redirect URI.
    return_address TEXT NOT NULL,
    -- The SHA-256 of the secret that the code works with (PKCE).
    code_challenge BYTEA NOT NULL CHECK (octet_length(code_challenge) = 32),
    connected_at TIMESTAMPTZ NOT NULL,
    -- When it last got a token: null until it has exchanged its code.
    last_used_at TIMESTAMPTZ,
    -- When its last token expires.
    expires_at TIMESTAMPTZ NOT NULL
);

-- A user's apps, a page at a time, the latest first.
CREATE INDEX connected_apps_user_id_idx
    ON identity.connected_apps (user_id, connected_at, id);
-- The sweep.
CREATE INDEX connected_apps_expires_at_idx ON identity.connected_apps (expires_at);
