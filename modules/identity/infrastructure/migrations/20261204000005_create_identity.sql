-- Passwords, sessions and one-time links. Tokens are stored as SHA-256
-- hashes only, so a copy of this database contains no working token.
--
-- Each table's primary key is a UUID (ADR 0028). A token is looked up by
-- its hash, which is unique beside it; the adapter that stores a token
-- makes its id, a version 7 UUID, since nothing else uses it.

CREATE TABLE identity.credentials (
    -- A users-module id: one row per user. No foreign key: modules own
    -- their data.
    user_id UUID PRIMARY KEY,
    -- Argon2id, in PHC string format.
    password_hash TEXT NOT NULL,
    email_verified_at TIMESTAMPTZ,
    created_at TIMESTAMPTZ NOT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);

-- Each sign-in starts a session: a chain of refresh tokens, each used once.
CREATE TABLE identity.refresh_tokens (
    id UUID PRIMARY KEY,
    token_hash BYTEA NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
    session_id UUID NOT NULL,
    user_id UUID NOT NULL,
    issued_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    used_at TIMESTAMPTZ,
    revoked_at TIMESTAMPTZ
);
CREATE INDEX refresh_tokens_session_idx ON identity.refresh_tokens (session_id);
CREATE INDEX refresh_tokens_user_idx ON identity.refresh_tokens (user_id);

-- The tokens in email links: confirming an address, resetting a password.
CREATE TABLE identity.one_time_tokens (
    id UUID PRIMARY KEY,
    token_hash BYTEA NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
    user_id UUID NOT NULL,
    purpose TEXT NOT NULL CHECK (purpose IN ('verify_email', 'reset_password')),
    issued_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    used_at TIMESTAMPTZ
);
CREATE INDEX one_time_tokens_user_idx ON identity.one_time_tokens (user_id, purpose);
