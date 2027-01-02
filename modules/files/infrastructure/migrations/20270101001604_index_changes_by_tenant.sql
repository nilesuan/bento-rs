-- no-transaction
-- A tenant's list of changes, newest first.
CREATE INDEX CONCURRENTLY changes_tenant_idx ON files.changes (tenant_id, changed_at, id);
