-- As files.files.tenant_id: the tenant where somebody made the change.
SET LOCAL lock_timeout = '5s';

ALTER TABLE files.changes
    ADD COLUMN tenant_id UUID NOT NULL DEFAULT '00000000-0000-0000-0000-000000000000';
