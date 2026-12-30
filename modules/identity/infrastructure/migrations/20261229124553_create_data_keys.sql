-- The versions of the key that encrypts the passwords' hashes (ADR 0180) and
-- signs the rows that say who someone is (ADR 0182). Each is locked with the
-- root key, which is in the settings (APP_ENCRYPTION_KEY) and never in the
-- database.
CREATE TABLE identity.data_keys (
    id UUID PRIMARY KEY,
    -- What a row's key_version names.
    version INTEGER NOT NULL UNIQUE CHECK (version > 0),
    locked_key BYTEA NOT NULL,
    created_at TIMESTAMPTZ NOT NULL,
    -- Since when no row needs this version, while there is a newer one.
    unused_since TIMESTAMPTZ,
    -- When it was retired: a row that needs it does not count from then on.
    -- For reading only. What proves it is locked in with the key.
    retired_at TIMESTAMPTZ
);
