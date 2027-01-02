-- no-transaction
CREATE INDEX CONCURRENTLY group_policies_tenant_idx ON access.group_policies (tenant_id, group_id);
