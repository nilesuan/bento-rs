-- no-transaction
CREATE INDEX CONCURRENTLY group_roles_tenant_idx ON access.group_roles (tenant_id, group_id);
