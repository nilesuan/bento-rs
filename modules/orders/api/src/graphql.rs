use async_graphql::{Object, Result};
use kernel::{ErrorKind, PageRequest};
use orders_application::OrdersUseCases;
use uuid::Uuid;
use web::graphql_error;

use crate::dto::{OrderDto, PlaceOrderRequest};

/// The orders fields of the GraphQL `Query` root.
pub struct OrdersQuery {
    use_cases: OrdersUseCases,
}

impl OrdersQuery {
    pub fn new(use_cases: OrdersUseCases) -> Self {
        Self { use_cases }
    }
}

#[Object]
impl OrdersQuery {
    /// The order with this id, or null if there is none.
    async fn order(&self, id: Uuid) -> Result<Option<OrderDto>> {
        match self.use_cases.get_order.execute(id).await {
            Ok(order) => Ok(Some(order.into())),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(graphql_error(err)),
        }
    }

    /// A customer's orders, oldest first.
    async fn orders(
        &self,
        customer_id: Uuid,
        limit: Option<u32>,
        offset: Option<u32>,
    ) -> Result<Vec<OrderDto>> {
        let page = PageRequest::new(limit, offset).map_err(graphql_error)?;
        let orders = self
            .use_cases
            .list_customer_orders
            .execute(customer_id, page)
            .await
            .map_err(graphql_error)?;
        Ok(orders.into_iter().map(OrderDto::from).collect())
    }
}

/// The orders fields of the GraphQL `Mutation` root.
pub struct OrdersMutation {
    use_cases: OrdersUseCases,
}

impl OrdersMutation {
    pub fn new(use_cases: OrdersUseCases) -> Self {
        Self { use_cases }
    }
}

#[Object]
impl OrdersMutation {
    /// Places an order for an existing customer.
    async fn place_order(&self, input: PlaceOrderRequest) -> Result<OrderDto> {
        let order = self
            .use_cases
            .place_order
            .execute(input.into())
            .await
            .map_err(graphql_error)?;
        Ok(order.into())
    }

    /// Cancels an order. Fails with `CONFLICT` if it is already cancelled.
    async fn cancel_order(&self, id: Uuid) -> Result<OrderDto> {
        let order = self
            .use_cases
            .cancel_order
            .execute(id)
            .await
            .map_err(graphql_error)?;
        Ok(order.into())
    }
}
