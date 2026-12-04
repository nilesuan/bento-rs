use std::sync::Arc;

use kernel::{Actor, AppError, Clock};
use orders_domain::{OrderError, OrderId, OrderRepository, permissions};
use uuid::Uuid;

use crate::OrderView;

/// Cancels an order. Customers may cancel their own; anyone else needs
/// [`permissions::CANCEL_ANY_ORDER`]. Fails with `orders.already_cancelled`
/// the second time.
///
/// Someone who may see the order but not cancel it (support staff, with
/// [`permissions::READ_ANY_ORDER`]) is told so (403); to anyone else
/// another customer's order does not exist (404).
#[derive(Clone)]
pub struct CancelOrder {
    orders: Arc<dyn OrderRepository>,
    clock: Arc<dyn Clock>,
}

impl CancelOrder {
    pub fn new(orders: Arc<dyn OrderRepository>, clock: Arc<dyn Clock>) -> Self {
        Self { orders, clock }
    }

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<OrderView, AppError> {
        actor.require_authenticated()?;
        let mut order = self
            .orders
            .find_by_id(OrderId::from_uuid(id))
            .await?
            .ok_or(OrderError::NotFound)?;
        let owner = order.customer_id().as_uuid();
        if !actor.is(owner) && !actor.can(permissions::CANCEL_ANY_ORDER) {
            actor.require_owner_or(owner, permissions::READ_ANY_ORDER, OrderError::NotFound)?;
            actor.require(permissions::CANCEL_ANY_ORDER)?;
        }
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
        testing::{KnownCustomers, clock, customer},
    };

    async fn placed_order(orders: Arc<InMemoryOrderRepository>, customer_id: Uuid) -> Uuid {
        PlaceOrder::new(
            orders,
            Arc::new(KnownCustomers(vec![customer_id])),
            Arc::new(clock()),
        )
        .execute(&customer(customer_id), PlaceOrderInput { total_cents: 100 })
        .await
        .unwrap()
        .id
    }

    #[tokio::test]
    async fn cancels_an_order_once() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let ada = Uuid::now_v7();
        let id = placed_order(orders.clone(), ada).await;
        let cancel = CancelOrder::new(orders, Arc::new(clock()));

        let cancelled = cancel.execute(&customer(ada), id).await.unwrap();
        assert_eq!(cancelled.status, OrderStatus::Cancelled);

        let err = cancel.execute(&customer(ada), id).await.unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Conflict);
        assert_eq!(err.code(), "orders.already_cancelled");
    }

    #[tokio::test]
    async fn other_customers_cannot_cancel_it() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let id = placed_order(orders.clone(), Uuid::now_v7()).await;
        let cancel = CancelOrder::new(orders, Arc::new(clock()));

        let err = cancel
            .execute(&customer(Uuid::now_v7()), id)
            .await
            .unwrap_err();

        assert_eq!(err.code(), "orders.not_found");
    }

    #[tokio::test]
    async fn staff_who_may_only_read_orders_are_told_they_cannot_cancel() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let id = placed_order(orders.clone(), Uuid::now_v7()).await;
        let cancel = CancelOrder::new(orders, Arc::new(clock()));
        let staff = |grant: &str| Actor::user(Uuid::now_v7(), [grant]);

        let support = cancel
            .execute(&staff("orders.read_any"), id)
            .await
            .unwrap_err();
        assert_eq!(support.kind(), ErrorKind::Forbidden);
        assert_eq!(support.code(), "authorization.denied");

        let manager = cancel
            .execute(&staff("orders.cancel_any"), id)
            .await
            .unwrap();
        assert_eq!(manager.status, OrderStatus::Cancelled);
    }

    #[tokio::test]
    async fn an_unknown_order_is_not_found() {
        let cancel = CancelOrder::new(
            Arc::new(InMemoryOrderRepository::default()),
            Arc::new(clock()),
        );

        let err = cancel
            .execute(&customer(Uuid::now_v7()), Uuid::now_v7())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "orders.not_found");
    }
}
