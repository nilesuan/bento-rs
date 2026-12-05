use std::sync::Arc;

use kernel::{Actor, AppError, Authorizer, Page, PageRequest};
use orders_domain::{
    CustomerId, OrderRepository,
    authorization::{ALL_ORDERS, CUSTOMER_ID, LIST_ORDERS},
};
use uuid::Uuid;

use crate::OrderView;

/// Lists a customer's orders, a page at a time, newest first: the signed-in
/// user's own when
/// no customer is given. Needs `orders:ListOrders` on `urn:bento::orders:order/*`,
/// with the customer as `orders:CustomerId`.
#[derive(Clone)]
pub struct ListCustomerOrders {
    authorizer: Arc<dyn Authorizer>,
    orders: Arc<dyn OrderRepository>,
}

impl ListCustomerOrders {
    pub fn new(authorizer: Arc<dyn Authorizer>, orders: Arc<dyn OrderRepository>) -> Self {
        Self { authorizer, orders }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        customer_id: Option<Uuid>,
        page: PageRequest,
    ) -> Result<Page<OrderView>, AppError> {
        let customer_id = customer_id.or(actor.user_id());
        let mut request = LIST_ORDERS.on(ALL_ORDERS);
        if let Some(id) = customer_id {
            request = request.with(CUSTOMER_ID, id);
        }
        self.authorizer.authorize(actor, &request).await?;
        let customer_id = match customer_id {
            Some(id) => id,
            None => actor.require_user()?,
        };
        let orders = self
            .orders
            .list_by_customer(CustomerId::from_uuid(customer_id), page)
            .await?;
        Ok(orders.map(|order| OrderView::from(&order)))
    }
}

#[cfg(test)]
mod tests {
    use kernel::testing::FakeAuthorizer;
    use orders_infrastructure::InMemoryOrderRepository;

    use super::*;
    use crate::testing::{customer, stored_order};

    #[tokio::test]
    async fn lists_the_callers_own_orders_by_default() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let ada = Uuid::now_v7();
        stored_order(&orders, ada).await;
        stored_order(&orders, Uuid::now_v7()).await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());

        let listed = ListCustomerOrders::new(authorizer.clone(), orders)
            .execute(&customer(ada), None, PageRequest::default())
            .await
            .unwrap();

        assert_eq!(listed.items().len(), 1);
        assert_eq!(listed.items()[0].customer_id, ada);
        assert_eq!(
            authorizer.asked(),
            [LIST_ORDERS.on(ALL_ORDERS).with(CUSTOMER_ID, ada)]
        );
    }

    #[tokio::test]
    async fn refuses_what_no_policy_allows() {
        let list = ListCustomerOrders::new(
            Arc::new(FakeAuthorizer::deny_all()),
            Arc::new(InMemoryOrderRepository::default()),
        );

        let other = list
            .execute(
                &customer(Uuid::now_v7()),
                Some(Uuid::now_v7()),
                PageRequest::default(),
            )
            .await
            .unwrap_err();
        let anonymous = list
            .execute(&Actor::anonymous(), None, PageRequest::default())
            .await
            .unwrap_err();

        assert_eq!(other.code(), "authorization.denied");
        assert_eq!(anonymous.code(), "authentication.required");
    }
}
