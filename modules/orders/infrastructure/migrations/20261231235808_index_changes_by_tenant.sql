-- no-transaction
-- A tenant's records, a page at a time, the newest first.
CREATE INDEX CONCURRENTLY changes_tenant_idx ON orders.changes (tenant_id, changed_at, id);
