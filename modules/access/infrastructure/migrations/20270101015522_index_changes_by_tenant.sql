-- no-transaction
-- A tenant's list of changes, newest first.
CREATE INDEX CONCURRENTLY changes_tenant_idx ON access.changes (tenant_id, changed_at, id);
