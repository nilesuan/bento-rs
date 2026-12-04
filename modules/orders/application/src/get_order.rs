use std::sync::Arc;

use kernel::{Actor, AppError};
use orders_domain::{OrderError, OrderId, OrderRepository, permissions};
use uuid::Uuid;

use crate::OrderView;

/// Fetches one order. Customers may read their own; anyone else needs
/// [`permissions::READ_ANY_ORDER`]. Orders the actor may not read are
/// `orders.not_found`, like orders that do not exist.
#[derive(Clone)]
pub struct GetOrder {
    orders: Arc<dyn OrderRepository>,
}

impl GetOrder {
    pub fn new(orders: Arc<dyn OrderRepository>) -> Self {
        Self { orders }
    }

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<OrderView, AppError> {
        actor.require_authenticated()?;
        let order = self
            .orders
            .find_by_id(OrderId::from_uuid(id))
            .await?
            .ok_or(OrderError::NotFound)?;
        actor.require_owner_or(
            order.customer_id().as_uuid(),
            permissions::READ_ANY_ORDER,
            OrderError::NotFound,
        )?;
        Ok(OrderView::from(&order))
    }
}

#[cfg(test)]
mod tests {
    use orders_infrastructure::InMemoryOrderRepository;

    use super::*;
    use crate::{
        PlaceOrder, PlaceOrderInput,
        testing::{KnownCustomers, clock, customer},
    };

    #[tokio::test]
    async fn customers_read_their_own_orders_and_support_reads_any() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let ada = Uuid::now_v7();
        let placed = PlaceOrder::new(
            orders.clone(),
            Arc::new(KnownCustomers(vec![ada])),
            Arc::new(clock()),
        )
        .execute(&customer(ada), PlaceOrderInput { total_cents: 100 })
        .await
        .unwrap();
        let get_order = GetOrder::new(orders);

        assert!(get_order.execute(&customer(ada), placed.id).await.is_ok());
        let support = Actor::user(Uuid::now_v7(), ["orders.read_any"]);
        assert!(get_order.execute(&support, placed.id).await.is_ok());
        let err = get_order
            .execute(&customer(Uuid::now_v7()), placed.id)
            .await
            .unwrap_err();
        assert_eq!(err.code(), "orders.not_found");
    }
}
