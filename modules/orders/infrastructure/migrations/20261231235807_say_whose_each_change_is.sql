-- Whose each record is (ADR 0220): that of the tenant in which it was made.
SET LOCAL lock_timeout = '5s';

ALTER TABLE orders.changes
    ADD COLUMN tenant_id UUID NOT NULL DEFAULT '00000000-0000-0000-0000-000000000000';
