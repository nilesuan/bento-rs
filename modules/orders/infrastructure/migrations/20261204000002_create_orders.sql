-- The orders module owns every table in the `orders` schema.
CREATE TABLE orders.orders (
    id           UUID PRIMARY KEY,
    -- A users-module id. Deliberately no foreign key: modules never reference
    -- each other's tables. orders checks customers through users-contracts.
    customer_id  UUID NOT NULL,
    total_cents  BIGINT NOT NULL CHECK (total_cents > 0),
    status       TEXT NOT NULL CHECK (status IN ('placed', 'cancelled')),
    placed_at    TIMESTAMPTZ NOT NULL,
    cancelled_at TIMESTAMPTZ
);

CREATE INDEX orders_customer_idx ON orders.orders (customer_id, placed_at, id);
