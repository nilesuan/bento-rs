-- no-transaction
CREATE INDEX CONCURRENTLY principal_policies_tenant_idx ON access.principal_policies (tenant_id, principal_id);
