use std::sync::Arc;

use kernel::{Actor, AppError, Authorizer};
use orders_domain::{
    OrderError, OrderId, OrderRepository,
    authorization::{self, GET_ORDER, on_order},
};
use uuid::Uuid;

use crate::OrderView;

/// Fetches one order. Needs `orders:GetOrder` on `urn:bento::orders:order/<id>`, with
/// the order's facts in the request: customers read their own through
/// `OrdersSelfService`. An order the caller may not read is
/// `orders.not_found`, like one that does not exist.
#[derive(Clone)]
pub struct GetOrder {
    authorizer: Arc<dyn Authorizer>,
    orders: Arc<dyn OrderRepository>,
}

impl GetOrder {
    pub fn new(authorizer: Arc<dyn Authorizer>, orders: Arc<dyn OrderRepository>) -> Self {
        Self { authorizer, orders }
    }

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<OrderView, AppError> {
        let id = OrderId::from_uuid(id);
        // Policies test the order's facts, so it is loaded first; nothing
        // about it leaves this function unless the caller may read it.
        let order = self.orders.find_by_id(id).await?;
        let request = match &order {
            Some(order) => on_order(GET_ORDER, order),
            None => GET_ORDER.on(authorization::order(id)),
        };
        self.authorizer
            .authorize_or_hide(actor, &request, OrderError::NotFound.into())
            .await?;
        let order = order.ok_or(OrderError::NotFound)?;
        Ok(OrderView::from(&order))
    }
}

#[cfg(test)]
mod tests {
    use kernel::testing::FakeAuthorizer;
    use orders_infrastructure::InMemoryOrderRepository;

    use super::*;
    use crate::testing::{customer, stored_order};

    #[tokio::test]
    async fn asks_about_the_order_with_its_facts() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let ada = Uuid::now_v7();
        let order = stored_order(&orders, ada).await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());

        let found = GetOrder::new(authorizer.clone(), orders)
            .execute(&customer(ada), order.id().as_uuid())
            .await
            .unwrap();

        assert_eq!(found.id, order.id().as_uuid());
        assert_eq!(authorizer.asked(), [on_order(GET_ORDER, &order)]);
    }

    #[tokio::test]
    async fn orders_the_caller_may_not_read_do_not_exist() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let order = stored_order(&orders, Uuid::now_v7()).await;
        let id = order.id().as_uuid();
        let denied = GetOrder::new(Arc::new(FakeAuthorizer::deny_all()), orders.clone());
        let allowed = GetOrder::new(Arc::new(FakeAuthorizer::allow_all()), orders);

        let stranger = denied
            .execute(&customer(Uuid::now_v7()), id)
            .await
            .unwrap_err();
        let anonymous = denied.execute(&Actor::anonymous(), id).await.unwrap_err();
        let missing = allowed
            .execute(&customer(Uuid::now_v7()), Uuid::now_v7())
            .await
            .unwrap_err();

        assert_eq!(stranger.code(), "orders.not_found");
        assert_eq!(anonymous.code(), "authentication.required");
        assert_eq!(missing.code(), "orders.not_found");
    }
}
