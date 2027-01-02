-- no-transaction
CREATE INDEX CONCURRENTLY role_policies_tenant_idx ON access.role_policies (tenant_id, role_id);
