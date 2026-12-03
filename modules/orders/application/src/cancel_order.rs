use std::sync::Arc;

use kernel::{AppError, Clock};
use orders_domain::{OrderError, OrderId, OrderRepository};
use uuid::Uuid;

use crate::OrderView;

/// Cancels an order. Fails with `orders.already_cancelled` the second time.
#[derive(Clone)]
pub struct CancelOrder {
    orders: Arc<dyn OrderRepository>,
    clock: Arc<dyn Clock>,
}

impl CancelOrder {
    pub fn new(orders: Arc<dyn OrderRepository>, clock: Arc<dyn Clock>) -> Self {
        Self { orders, clock }
    }

    pub async fn execute(&self, id: Uuid) -> Result<OrderView, AppError> {
        let mut order = self
            .orders
            .find_by_id(OrderId::from_uuid(id))
            .await?
            .ok_or(OrderError::NotFound)?;
        order.cancel(self.clock.now())?;
        self.orders.update(&order).await?;
        Ok(OrderView::from(&order))
    }
}

#[cfg(test)]
mod tests {
    use kernel::ErrorKind;
    use orders_domain::OrderStatus;
    use orders_infrastructure::InMemoryOrderRepository;

    use super::*;
    use crate::{
        PlaceOrder, PlaceOrderInput,
        testing::{KnownCustomers, clock},
    };

    #[tokio::test]
    async fn cancels_an_order_once() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let customer_id = Uuid::now_v7();
        let placed = PlaceOrder::new(
            orders.clone(),
            Arc::new(KnownCustomers(vec![customer_id])),
            Arc::new(clock()),
        )
        .execute(PlaceOrderInput {
            customer_id,
            total_cents: 100,
        })
        .await
        .unwrap();
        let cancel = CancelOrder::new(orders, Arc::new(clock()));

        let cancelled = cancel.execute(placed.id).await.unwrap();
        assert_eq!(cancelled.status, OrderStatus::Cancelled);

        let err = cancel.execute(placed.id).await.unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Conflict);
        assert_eq!(err.code(), "orders.already_cancelled");
    }

    #[tokio::test]
    async fn an_unknown_order_is_not_found() {
        let cancel = CancelOrder::new(
            Arc::new(InMemoryOrderRepository::default()),
            Arc::new(clock()),
        );

        let err = cancel.execute(Uuid::now_v7()).await.unwrap_err();

        assert_eq!(err.code(), "orders.not_found");
    }
}
