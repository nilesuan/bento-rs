use std::sync::Arc;

use kernel::{Actor, AppError, Clock};
use orders_domain::{CustomerDirectory, CustomerId, Order, OrderError, OrderRepository};

use crate::OrderView;

#[derive(Debug, Clone)]
pub struct PlaceOrderInput {
    pub total_cents: i64,
}

/// Places an order for the signed-in user, who becomes its customer.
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

    pub async fn execute(
        &self,
        actor: &Actor,
        input: PlaceOrderInput,
    ) -> Result<OrderView, AppError> {
        let customer_id = CustomerId::from_uuid(actor.require_user()?);
        // Validate the order before paying for a lookup.
        let order = Order::place(customer_id, input.total_cents, self.clock.now())?;
        // An access token outlives a deleted user by a few minutes.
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
    use uuid::Uuid;

    use super::*;
    use crate::testing::{KnownCustomers, clock, customer};

    fn place_order(customers: Vec<Uuid>) -> PlaceOrder {
        PlaceOrder::new(
            Arc::new(InMemoryOrderRepository::default()),
            Arc::new(KnownCustomers(customers)),
            Arc::new(clock()),
        )
    }

    #[tokio::test]
    async fn places_an_order_for_the_signed_in_customer() {
        let customer_id = Uuid::now_v7();

        let order = place_order(vec![customer_id])
            .execute(
                &customer(customer_id),
                PlaceOrderInput { total_cents: 4_200 },
            )
            .await
            .unwrap();

        assert_eq!(order.customer_id, customer_id);
        assert_eq!(order.status, OrderStatus::Placed);
    }

    #[tokio::test]
    async fn anonymous_callers_must_sign_in() {
        let err = place_order(vec![])
            .execute(&Actor::Anonymous, PlaceOrderInput { total_cents: 4_200 })
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Unauthorized);
    }

    #[tokio::test]
    async fn refuses_a_customer_that_no_longer_exists() {
        let err = place_order(vec![])
            .execute(
                &customer(Uuid::now_v7()),
                PlaceOrderInput { total_cents: 4_200 },
            )
            .await
            .unwrap_err();

        assert_eq!(err.kind(), ErrorKind::Validation);
        assert_eq!(err.code(), "orders.unknown_customer");
    }

    #[tokio::test]
    async fn refuses_a_non_positive_total() {
        let customer_id = Uuid::now_v7();

        let err = place_order(vec![customer_id])
            .execute(&customer(customer_id), PlaceOrderInput { total_cents: 0 })
            .await
            .unwrap_err();

        assert_eq!(err.code(), "orders.invalid_total");
    }
}
