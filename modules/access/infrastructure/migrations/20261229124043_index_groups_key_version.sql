-- no-transaction
-- As on access.principals: for the rows that are not signed, and for those
-- that a new version of the module's key has not signed yet (ADR 0182).
CREATE INDEX CONCURRENTLY groups_key_version_idx ON access.groups (key_version);
