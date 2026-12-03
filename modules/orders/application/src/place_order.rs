use std::sync::Arc;

use kernel::{AppError, Clock};
use orders_domain::{CustomerDirectory, CustomerId, Order, OrderError, OrderRepository};
use uuid::Uuid;

use crate::OrderView;

#[derive(Debug, Clone)]
pub struct PlaceOrderInput {
    pub customer_id: Uuid,
    pub total_cents: i64,
}

/// Places an order for an existing customer.
#[derive(Clone)]
pub struct PlaceOrder {
    orders: Arc<dyn OrderRepository>,
    customers: Arc<dyn CustomerDirectory>,
    clock: Arc<dyn Clock>,
}

impl PlaceOrder {
    pub fn new(
        orders: Arc<dyn OrderRepository>,
        customers: Arc<dyn CustomerDirectory>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            orders,
            customers,
            clock,
        }
    }

    pub async fn execute(&self, input: PlaceOrderInput) -> Result<OrderView, AppError> {
        let customer_id = CustomerId::from_uuid(input.customer_id);
        // Validate the order before paying for a lookup.
        let order = Order::place(customer_id, input.total_cents, self.clock.now())?;
        if !self.customers.exists(customer_id).await? {
            return Err(OrderError::UnknownCustomer.into());
        }

        self.orders.insert(&order).await?;
        Ok(OrderView::from(&order))
    }
}

#[cfg(test)]
mod tests {
    use kernel::ErrorKind;
    use orders_domain::OrderStatus;
    use orders_infrastructure::InMemoryOrderRepository;

    use super::*;
    use crate::testing::{KnownCustomers, clock};

    fn place_order(customers: Vec<Uuid>) -> PlaceOrder {
        PlaceOrder::new(
            Arc::new(InMemoryOrderRepository::default()),
            Arc::new(KnownCustomers(customers)),
            Arc::new(clock()),
        )
    }

    #[tokio::test]
    async fn places_an_order_for_a_known_customer() {
        let customer_id = Uuid::now_v7();

        let order = place_order(vec![customer_id])
            .execute(PlaceOrderInput {
                customer_id,
                total_cents: 4_200,
            })
            .await
            .unwrap();

        assert_eq!(order.customer_id, customer_id);
        assert_eq!(order.status, OrderStatus::Placed);
    }

    #[tokio::test]
    async fn refuses_an_unknown_customer() {
        let err = place_order(vec![])
            .execute(PlaceOrderInput {
                customer_id: Uuid::now_v7(),
                total_cents: 4_200,
            })
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Validation);
        assert_eq!(err.code(), "orders.unknown_customer");
    }

    #[tokio::test]
    async fn refuses_a_non_positive_total() {
        let customer_id = Uuid::now_v7();

        let err = place_order(vec![customer_id])
            .execute(PlaceOrderInput {
                customer_id,
                total_cents: 0,
            })
            .await
            .unwrap_err();

        assert_eq!(err.code(), "orders.invalid_total");
    }
}
