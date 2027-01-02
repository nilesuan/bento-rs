-- no-transaction
-- As policies_tenant_name_key.
CREATE UNIQUE INDEX CONCURRENTLY roles_tenant_name_key ON access.roles (tenant_id, name);
