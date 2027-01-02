-- no-transaction
-- A tenant's files, by when they came.
CREATE INDEX CONCURRENTLY files_tenant_idx ON files.files (tenant_id, created_at, id);
