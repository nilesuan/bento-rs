use std::sync::Arc;

use kernel::{Actor, AppError, Authorizer, Clock, denied};
use orders_domain::{
    OrderError, OrderId, OrderRepository,
    authorization::{self, CANCEL_ORDER, GET_ORDER, on_order},
};
use uuid::Uuid;

use crate::OrderView;

/// Cancels an order. Needs `orders:CancelOrder` on `orders:order/<id>`,
/// with the order's facts: customers cancel their own through
/// `OrdersSelfService`. Fails with `orders.already_cancelled` the second
/// time.
///
/// Someone who may read the order but not cancel it (support staff, with
/// `OrdersReadOnlyAccess`) is told so (403); to anyone else the order does
/// not exist (404).
#[derive(Clone)]
pub struct CancelOrder {
    authorizer: Arc<dyn Authorizer>,
    orders: Arc<dyn OrderRepository>,
    clock: Arc<dyn Clock>,
}

impl CancelOrder {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        orders: Arc<dyn OrderRepository>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            orders,
            clock,
        }
    }

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<OrderView, AppError> {
        let id = OrderId::from_uuid(id);
        let order = self.orders.find_by_id(id).await?;
        let request = match &order {
            Some(order) => on_order(CANCEL_ORDER, order),
            None => CANCEL_ORDER.on(authorization::order(id)),
        };
        let decision = self.authorizer.decide(actor, &request).await?;
        if !decision.is_allowed() {
            let may_read = match &order {
                Some(order) => self
                    .authorizer
                    .decide(actor, &on_order(GET_ORDER, order))
                    .await?
                    .is_allowed(),
                None => false,
            };
            return Err(if may_read || actor.is_anonymous() {
                denied(actor, &request, decision)
            } else {
                OrderError::NotFound.into()
            });
        }
        let mut order = order.ok_or(OrderError::NotFound)?;
        order.cancel(self.clock.now())?;
        self.orders.update(&order).await?;
        Ok(OrderView::from(&order))
    }
}

#[cfg(test)]
mod tests {
    use kernel::testing::FakeAuthorizer;
    use orders_domain::OrderStatus;
    use orders_infrastructure::InMemoryOrderRepository;

    use super::*;
    use crate::testing::{clock, customer, stored_order};

    fn cancel(authorizer: FakeAuthorizer, orders: &Arc<InMemoryOrderRepository>) -> CancelOrder {
        CancelOrder::new(Arc::new(authorizer), orders.clone(), Arc::new(clock()))
    }

    #[tokio::test]
    async fn cancels_an_order_once_asking_with_its_facts() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let ada = Uuid::now_v7();
        let order = stored_order(&orders, ada).await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());
        let cancel = CancelOrder::new(authorizer.clone(), orders, Arc::new(clock()));
        let id = order.id().as_uuid();

        let cancelled = cancel.execute(&customer(ada), id).await.unwrap();
        let again = cancel.execute(&customer(ada), id).await.unwrap_err();

        assert_eq!(cancelled.status, OrderStatus::Cancelled);
        assert_eq!(again.code(), "orders.already_cancelled");
        assert_eq!(authorizer.asked()[0], on_order(CANCEL_ORDER, &order));
    }

    #[tokio::test]
    async fn callers_who_may_read_the_order_are_told_they_may_not_cancel_it() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let order = stored_order(&orders, Uuid::now_v7()).await;
        let support = cancel(
            FakeAuthorizer::allowing(|_, request| request.action() == GET_ORDER),
            &orders,
        );

        let err = support
            .execute(&customer(Uuid::now_v7()), order.id().as_uuid())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "authorization.denied");
    }

    #[tokio::test]
    async fn to_everyone_else_the_order_does_not_exist() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let id = stored_order(&orders, Uuid::now_v7()).await.id().as_uuid();
        let denied = cancel(FakeAuthorizer::deny_all(), &orders);
        let allowed = cancel(FakeAuthorizer::allow_all(), &orders);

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
