-- The users module owns every table in the `users` schema. Other modules
-- must not read or reference these tables; they go through users-contracts.
CREATE TABLE users.users (
    id         UUID PRIMARY KEY,
    email      TEXT NOT NULL UNIQUE,
    name       TEXT NOT NULL,
    created_at TIMESTAMPTZ NOT NULL
);

CREATE INDEX users_created_at_idx ON users.users (created_at, id);
