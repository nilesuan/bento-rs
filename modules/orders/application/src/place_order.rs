use std::sync::Arc;

use kernel::{Actor, AppError, Authorizer, Clock};
use orders_domain::{
    CustomerDirectory, CustomerId, Order, OrderError, OrderRepository,
    authorization::{ALL_ORDERS, CUSTOMER_ID, PLACE_ORDER, TOTAL_CENTS},
};

use crate::OrderView;

#[derive(Debug, Clone)]
pub struct PlaceOrderInput {
    pub total_cents: i64,
}

/// Places an order for the signed-in user, who becomes its customer.
///
/// Needs `orders:PlaceOrder` on `urn:bento::orders:order/*`. The request carries the
/// customer (`orders:CustomerId`) and the total (`orders:TotalCents`), so a
/// policy can, for example, deny orders over some amount.
#[derive(Clone)]
pub struct PlaceOrder {
    authorizer: Arc<dyn Authorizer>,
    orders: Arc<dyn OrderRepository>,
    customers: Arc<dyn CustomerDirectory>,
    clock: Arc<dyn Clock>,
}

impl PlaceOrder {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        orders: Arc<dyn OrderRepository>,
        customers: Arc<dyn CustomerDirectory>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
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
        let mut request = PLACE_ORDER
            .on(ALL_ORDERS)
            .with(TOTAL_CENTS, input.total_cents);
        if let Some(id) = actor.user_id() {
            request = request.with(CUSTOMER_ID, id);
        }
        self.authorizer.authorize(actor, &request).await?;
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
    use kernel::testing::FakeAuthorizer;
    use orders_domain::OrderStatus;
    use orders_infrastructure::InMemoryOrderRepository;
    use uuid::Uuid;

    use super::*;
    use crate::testing::{KnownCustomers, clock, customer};

    fn place_order(authorizer: &Arc<FakeAuthorizer>, customers: Vec<Uuid>) -> PlaceOrder {
        PlaceOrder::new(
            authorizer.clone(),
            Arc::new(InMemoryOrderRepository::default()),
            Arc::new(KnownCustomers(customers)),
            Arc::new(clock()),
        )
    }

    fn total(total_cents: i64) -> PlaceOrderInput {
        PlaceOrderInput { total_cents }
    }

    #[tokio::test]
    async fn places_an_order_for_the_signed_in_customer() {
        let authorizer = Arc::new(FakeAuthorizer::allow_all());
        let ada = Uuid::now_v7();

        let order = place_order(&authorizer, vec![ada])
            .execute(&customer(ada), total(4_200))
            .await
            .unwrap();

        assert_eq!(order.customer_id, ada);
        assert_eq!(order.status, OrderStatus::Placed);
        assert_eq!(
            authorizer.asked(),
            [PLACE_ORDER
                .on(ALL_ORDERS)
                .with(TOTAL_CENTS, 4_200)
                .with(CUSTOMER_ID, ada)]
        );
    }

    #[tokio::test]
    async fn refuses_callers_no_policy_allows() {
        let authorizer = Arc::new(FakeAuthorizer::deny_all());
        let place = place_order(&authorizer, vec![]);

        let anonymous = place
            .execute(&Actor::anonymous(), total(4_200))
            .await
            .unwrap_err();
        let user = place
            .execute(&customer(Uuid::now_v7()), total(4_200))
            .await
            .unwrap_err();

        assert_eq!(anonymous.code(), "authentication.required");
        assert_eq!(user.code(), "authorization.denied");
    }

    #[tokio::test]
    async fn refuses_a_customer_that_no_longer_exists() {
        let authorizer = Arc::new(FakeAuthorizer::allow_all());

        let err = place_order(&authorizer, vec![])
            .execute(&customer(Uuid::now_v7()), total(4_200))
            .await
            .unwrap_err();

        // A signed-in caller whose user is gone: their request cannot be
        // met as sent, so 422, not 401, which would invite signing in again.
        assert_eq!(err.code(), "orders.unknown_customer");
        assert_eq!(err.kind(), kernel::ErrorKind::Validation);
    }

    #[tokio::test]
    async fn refuses_a_non_positive_total() {
        let authorizer = Arc::new(FakeAuthorizer::allow_all());
        let ada = Uuid::now_v7();

        let err = place_order(&authorizer, vec![ada])
            .execute(&customer(ada), total(0))
            .await
            .unwrap_err();

        assert_eq!(err.code(), "orders.invalid_total");
    }

    #[tokio::test]
    async fn refuses_a_total_graphql_cannot_send() {
        let authorizer = Arc::new(FakeAuthorizer::allow_all());
        let ada = Uuid::now_v7();
        let place = place_order(&authorizer, vec![ada]);

        let largest = place
            .execute(&customer(ada), total(2_147_483_647))
            .await
            .unwrap();
        let err = place
            .execute(&customer(ada), total(2_147_483_648))
            .await
            .unwrap_err();

        assert_eq!(largest.total_cents, 2_147_483_647);
        assert_eq!(err.code(), "orders.total_too_large");
        assert_eq!(err.kind(), kernel::ErrorKind::Validation);
    }
}
