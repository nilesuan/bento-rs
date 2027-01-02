-- no-transaction
CREATE INDEX CONCURRENTLY role_assignments_tenant_idx ON access.role_assignments (tenant_id, principal_id);
