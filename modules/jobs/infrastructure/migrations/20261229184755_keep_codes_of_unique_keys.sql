-- What a job is unique by may be made of something that others can guess,
-- such as an address, and its hash then gives it away. In place of the hash
-- stands a code of it that only the module's key makes. It stays the same
-- when that key changes, since nothing could write it anew.
SET LOCAL lock_timeout = '5s';

ALTER TABLE jobs.unique_keys
    ADD COLUMN key_code BYTEA,
    ALTER COLUMN key_hash DROP NOT NULL;
