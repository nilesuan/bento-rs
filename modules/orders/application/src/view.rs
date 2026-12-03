use chrono::{DateTime, Utc};
use orders_domain::{Order, OrderStatus};
use uuid::Uuid;

/// An order as use cases return it: plain data, safe to hand to any transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderView {
    pub id: Uuid,
    pub customer_id: Uuid,
    pub total_cents: i64,
    pub status: OrderStatus,
    pub placed_at: DateTime<Utc>,
    pub cancelled_at: Option<DateTime<Utc>>,
}

impl From<&Order> for OrderView {
    fn from(order: &Order) -> Self {
        Self {
            id: order.id().as_uuid(),
            customer_id: order.customer_id().as_uuid(),
            total_cents: order.total_cents(),
            status: order.status(),
            placed_at: order.placed_at(),
            cancelled_at: order.cancelled_at(),
        }
    }
}
