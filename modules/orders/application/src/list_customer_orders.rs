use std::sync::Arc;

use kernel::{AccessRequest, Actor, AppError, Authorizer, Page, PageRequest};
use orders_domain::{
    CustomerId, OrderRepository,
    authorization::{ALL_ORDERS, CUSTOMER_ID, GET_ORDER, LIST_ORDERS, on_listed_order},
};
use uuid::Uuid;

use crate::OrderView;

/// Lists a customer's orders, a page at a time, newest first: the signed-in
/// user's own when no customer is given. Needs `orders:ListOrders` on
/// `urn:bento::orders:order/*`, with the customer as `orders:CustomerId`.
/// Then, since the page shows what reading each order shows, it asks
/// `orders:ListOrders` and `orders:GetOrder` on the same for each order on
/// the page, with the order's facts, and refuses the whole page if one is
/// refused: a policy that hides an order from a read hides it here too
/// (ADR 0071).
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
        let permissions = self.authorizer.authorize_first(actor, &request).await?;
        let customer_id = match customer_id {
            Some(id) => id,
            None => actor.require_user()?,
        };
        let orders = self
            .orders
            .list_by_customer(CustomerId::from_uuid(customer_id), page)
            .await?;
        let each: Vec<AccessRequest> = orders
            .items()
            .iter()
            .flat_map(|order| [LIST_ORDERS, GET_ORDER].map(|action| on_listed_order(action, order)))
            .collect();
        permissions.authorize_each(&each).await?;
        Ok(orders.map(|order| OrderView::from(&order)))
    }
}

#[cfg(test)]
mod tests {
    use kernel::{
        TimeDelta,
        testing::{FakeAuthorizer, unreadable_page},
    };
    use orders_domain::{Order, authorization::TOTAL_CENTS};
    use orders_infrastructure::InMemoryOrderRepository;

    use super::*;
    use crate::testing::{clock, customer, stored_order};

    #[tokio::test]
    async fn lists_the_callers_own_orders_by_default() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let ada = Uuid::now_v7();
        let hers = stored_order(&orders, ada).await;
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
            [
                LIST_ORDERS.on(ALL_ORDERS).with(CUSTOMER_ID, ada),
                on_listed_order(LIST_ORDERS, &hers),
                on_listed_order(GET_ORDER, &hers),
            ],
            "the list, then each order on the page with its facts"
        );
        assert_eq!(authorizer.reads(), 1, "of the caller's policies");
    }

    #[tokio::test]
    async fn an_order_the_caller_may_not_read_refuses_every_page_that_holds_it() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let ada = Uuid::now_v7();
        stored_order(&orders, ada).await;
        let earlier = clock().0 - TimeDelta::minutes(1);
        let large = Order::place(CustomerId::from_uuid(ada), 250_000, earlier).unwrap();
        orders.insert(&large).await.unwrap();
        let list = ListCustomerOrders::new(
            Arc::new(FakeAuthorizer::allowing(|_, request| {
                request.action() != GET_ORDER
                    || request.values(TOTAL_CENTS) != Some(&["250000".to_owned()][..])
            })),
            orders,
        );
        let support = customer(Uuid::now_v7());

        let newest = list
            .execute(
                &support,
                Some(ada),
                PageRequest::new(Some("1"), None, None).unwrap(),
            )
            .await
            .unwrap();
        let err = list
            .execute(&support, Some(ada), PageRequest::default())
            .await
            .unwrap_err();

        assert_eq!(newest.items().len(), 1, "a page without it is listed");
        assert_eq!(err.code(), "authorization.denied");
        assert!(
            !err.message().contains(&large.id().to_string()),
            "it names no order: {}",
            err.message()
        );
    }

    #[tokio::test]
    async fn refuses_what_no_policy_allows_before_it_reads_a_page() {
        let list = ListCustomerOrders::new(
            Arc::new(FakeAuthorizer::deny_all()),
            Arc::new(InMemoryOrderRepository::default()),
        );

        let other = list
            .execute(
                &customer(Uuid::now_v7()),
                Some(Uuid::now_v7()),
                unreadable_page(),
            )
            .await
            .unwrap_err();
        let anonymous = list
            .execute(&Actor::anonymous(), None, unreadable_page())
            .await
            .unwrap_err();

        assert_eq!(other.code(), "authorization.denied");
        assert_eq!(anonymous.code(), "authentication.required");
    }
}
