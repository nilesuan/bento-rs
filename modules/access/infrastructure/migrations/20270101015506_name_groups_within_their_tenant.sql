-- no-transaction
-- As policies_tenant_name_key.
CREATE UNIQUE INDEX CONCURRENTLY groups_tenant_name_key ON access.groups (tenant_id, name);
