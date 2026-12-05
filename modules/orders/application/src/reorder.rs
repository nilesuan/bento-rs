use std::sync::Arc;

use kernel::{Actor, AppError, FeatureFlags};
use orders_domain::features::REORDER;
use uuid::Uuid;

use crate::{GetOrder, OrderView, PlaceOrder, PlaceOrderInput};

/// Places a new order for the caller, with the same total as an order they
/// may read. Behind the `orders:Reorder` feature: while it is off for the
/// caller, this is `feature.unavailable` (404), as if it did not exist.
///
/// It reads the order as [`GetOrder`] does and places the new one as
/// [`PlaceOrder`] does, so it needs what they need: `orders:GetOrder` on
/// the order, then `orders:PlaceOrder`.
#[derive(Clone)]
pub struct Reorder {
    features: Arc<dyn FeatureFlags>,
    get_order: GetOrder,
    place_order: PlaceOrder,
}

impl Reorder {
    pub fn new(
        features: Arc<dyn FeatureFlags>,
        get_order: GetOrder,
        place_order: PlaceOrder,
    ) -> Self {
        Self {
            features,
            get_order,
            place_order,
        }
    }

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<OrderView, AppError> {
        // Before anything else: to a caller it is off for, the feature does
        // not exist, so they learn nothing about the order either.
        self.features.require(actor, REORDER).await?;
        let order = self.get_order.execute(actor, id).await?;
        self.place_order
            .execute(
                actor,
                PlaceOrderInput {
                    total_cents: order.total_cents,
                },
            )
            .await
    }
}

#[cfg(test)]
mod tests {
    use kernel::{
        PageRequest,
        testing::{FakeAuthorizer, FakeFeatures},
    };
    use orders_domain::{
        CustomerId, MAX_TOTAL_CENTS, Order, OrderId, OrderRepository, OrderStatus,
        authorization::{ALL_ORDERS, CUSTOMER_ID, GET_ORDER, PLACE_ORDER, TOTAL_CENTS, on_order},
    };
    use orders_infrastructure::InMemoryOrderRepository;

    use super::*;
    use crate::testing::{KnownCustomers, clock, customer, stored_order};

    fn reorder(
        features: FakeFeatures,
        authorizer: &Arc<FakeAuthorizer>,
        orders: &Arc<InMemoryOrderRepository>,
        customers: Vec<Uuid>,
    ) -> Reorder {
        Reorder::new(
            Arc::new(features),
            GetOrder::new(authorizer.clone(), orders.clone()),
            PlaceOrder::new(
                authorizer.clone(),
                orders.clone(),
                Arc::new(KnownCustomers(customers)),
                Arc::new(clock()),
            ),
        )
    }

    async fn orders_of(orders: &InMemoryOrderRepository, customer: Uuid) -> usize {
        orders
            .list_by_customer(CustomerId::from_uuid(customer), PageRequest::default())
            .await
            .unwrap()
            .items()
            .len()
    }

    #[tokio::test]
    async fn while_the_feature_is_off_reordering_does_not_exist() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let ada = Uuid::now_v7();
        let order = stored_order(&orders, ada).await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());

        let err = reorder(FakeFeatures::off(), &authorizer, &orders, vec![ada])
            .execute(&customer(ada), order.id().as_uuid())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "feature.unavailable");
        assert!(authorizer.asked().is_empty(), "nothing else was asked");
        assert_eq!(orders_of(&orders, ada).await, 1);
    }

    #[tokio::test]
    async fn places_the_same_order_again_for_the_caller() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let ada = Uuid::now_v7();
        let order = stored_order(&orders, ada).await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());

        let again = reorder(
            FakeFeatures::on(&[REORDER]),
            &authorizer,
            &orders,
            vec![ada],
        )
        .execute(&customer(ada), order.id().as_uuid())
        .await
        .unwrap();

        assert_ne!(again.id, order.id().as_uuid());
        assert_eq!(again.customer_id, ada);
        assert_eq!(again.total_cents, order.total_cents());
        assert_eq!(orders_of(&orders, ada).await, 2);
        assert_eq!(
            authorizer.asked(),
            [
                on_order(GET_ORDER, &order),
                PLACE_ORDER
                    .on(ALL_ORDERS)
                    .with(TOTAL_CENTS, order.total_cents())
                    .with(CUSTOMER_ID, ada),
            ]
        );
    }

    #[tokio::test]
    async fn an_order_the_caller_may_not_read_is_not_found() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let bob = Uuid::now_v7();
        let order = stored_order(&orders, bob).await;
        let ada = Uuid::now_v7();
        let authorizer = Arc::new(FakeAuthorizer::allowing(|_, request| {
            request.action() == PLACE_ORDER
        }));

        let err = reorder(
            FakeFeatures::on(&[REORDER]),
            &authorizer,
            &orders,
            vec![ada, bob],
        )
        .execute(&customer(ada), order.id().as_uuid())
        .await
        .unwrap_err();

        assert_eq!(err.code(), "orders.not_found");
        assert_eq!(orders_of(&orders, ada).await, 0);
    }

    #[tokio::test]
    async fn an_order_stored_with_a_total_graphql_cannot_send_is_not_placed_again() {
        let orders = Arc::new(InMemoryOrderRepository::default());
        let ada = Uuid::now_v7();
        // Placed before totals were limited.
        let order = Order::restore(
            OrderId::generate(),
            CustomerId::from_uuid(ada),
            MAX_TOTAL_CENTS + 1,
            OrderStatus::Placed,
            clock().0,
            None,
        );
        orders.insert(&order).await.unwrap();

        let err = reorder(
            FakeFeatures::on(&[REORDER]),
            &Arc::new(FakeAuthorizer::allow_all()),
            &orders,
            vec![ada],
        )
        .execute(&customer(ada), order.id().as_uuid())
        .await
        .unwrap_err();

        assert_eq!(err.code(), "orders.total_too_large");
        assert_eq!(orders_of(&orders, ada).await, 1);
    }
}
