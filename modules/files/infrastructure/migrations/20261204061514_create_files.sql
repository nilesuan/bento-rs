-- The files module owns every table in the `files` schema. Contents are
-- not here: they are in the blob store (FILES_STORAGE), under blob_key.
CREATE TABLE files.files (
    id           UUID PRIMARY KEY,
    -- A users-module id. Deliberately no foreign key: modules never reference
    -- each other's tables.
    owner_id     UUID NOT NULL,
    name         TEXT NOT NULL CHECK (char_length(name) BETWEEN 1 AND 255),
    content_type TEXT NOT NULL CHECK (char_length(content_type) BETWEEN 3 AND 255),
    size_bytes   BIGINT NOT NULL CHECK (size_bytes >= 0),
    -- Two records never share content: deleting one would delete the other's.
    blob_key     TEXT NOT NULL UNIQUE,
    created_at   TIMESTAMPTZ NOT NULL
);

CREATE INDEX files_owner_idx ON files.files (owner_id, created_at, id);
