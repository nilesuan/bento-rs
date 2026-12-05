-- Service accounts: programs that call the API, and the client secrets
-- they exchange for access tokens. Secrets are stored as SHA-256 hashes
-- only, as the other tokens are.

CREATE TABLE identity.service_accounts (
    -- Also the OAuth client id.
    id UUID PRIMARY KEY,
    name TEXT NOT NULL UNIQUE CHECK (name ~ '^[a-z][a-z0-9_-]{0,62}$'),
    description TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL
);

-- The service accounts, listed a page at a time, the newest first.
CREATE INDEX service_accounts_created_at_idx ON identity.service_accounts (created_at, id);

CREATE TABLE identity.client_secrets (
    id UUID PRIMARY KEY,
    service_account_id UUID NOT NULL
        REFERENCES identity.service_accounts (id) ON DELETE CASCADE,
    token_hash BYTEA NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
    created_at TIMESTAMPTZ NOT NULL,
    expires_at TIMESTAMPTZ NOT NULL,
    last_used_at TIMESTAMPTZ,
    revoked_at TIMESTAMPTZ
);

CREATE INDEX client_secrets_service_account_id_idx
    ON identity.client_secrets (service_account_id);
