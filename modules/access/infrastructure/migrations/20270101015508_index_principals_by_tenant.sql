-- no-transaction
-- Who holds something in a tenant.
CREATE INDEX CONCURRENTLY principals_tenant_idx ON access.principals (tenant_id);
