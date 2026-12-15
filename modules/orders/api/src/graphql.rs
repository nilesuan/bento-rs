use async_graphql::{Context, Object, Result};
use kernel::ErrorKind;
use orders_application::OrdersUseCases;
use uuid::Uuid;
use web::{
    NullableIntConnection, NullableIntObject, connection, graphql_actor, graphql_error,
    graphql_page,
};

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
    /// One order: one of yours, or any that a policy lets you read
    /// (`orders:GetOrder`). Null if there is no such order you may read.
    async fn order(
        &self,
        ctx: &Context<'_>,
        id: Uuid,
    ) -> Result<Option<NullableIntObject<OrderDto>>> {
        match self
            .use_cases
            .get_order
            .execute(graphql_actor(ctx), id)
            .await
        {
            Ok(order) => Ok(Some(NullableIntObject(order.into(), "totalCents"))),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(graphql_error(err)),
        }
    }

    /// A customer's orders, newest first, a page at a time: yours when
    /// `customerId` is left out. Another customer's orders need a policy
    /// that allows `orders:ListOrders` for them. A page also needs
    /// `orders:ListOrders` and `orders:GetOrder` for each order on it, with
    /// the order's facts: a page that holds an order the caller may not
    /// read is refused whole, with `FORBIDDEN`. Pages hold the `first`
    /// orders (20, at most 100), older than the order `after` names, or the
    /// `last` ones, newer than the order `before` names.
    async fn orders(
        &self,
        ctx: &Context<'_>,
        customer_id: Option<Uuid>,
        first: Option<i32>,
        after: Option<String>,
        last: Option<i32>,
        before: Option<String>,
    ) -> Result<NullableIntConnection<OrderDto>> {
        let page = graphql_page(first, after, last, before)?;
        let orders = self
            .use_cases
            .list_customer_orders
            .execute(graphql_actor(ctx), customer_id, page)
            .await
            .map_err(graphql_error)?;
        Ok(NullableIntConnection(connection(orders.map(|order| {
            NullableIntObject(order.into(), "totalCents")
        }))))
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
    /// Places an order for the signed-in user.
    async fn place_order(&self, ctx: &Context<'_>, input: PlaceOrderRequest) -> Result<OrderDto> {
        let order = self
            .use_cases
            .place_order
            .execute(graphql_actor(ctx), input.into())
            .await
            .map_err(graphql_error)?;
        Ok(order.into())
    }

    /// Cancels one of your orders, or any that a policy lets you cancel
    /// (`orders:CancelOrder`). Fails with `CONFLICT` if it is already
    /// cancelled.
    async fn cancel_order(
        &self,
        ctx: &Context<'_>,
        id: Uuid,
    ) -> Result<NullableIntObject<OrderDto>> {
        let order = self
            .use_cases
            .cancel_order
            .execute(graphql_actor(ctx), id)
            .await
            .map_err(graphql_error)?;
        Ok(NullableIntObject(order.into(), "totalCents"))
    }

    /// Places the same order again for you: a new order with the total of
    /// one you may read (`orders:GetOrder`, then `orders:PlaceOrder`). While
    /// the `orders:Reorder` feature is off for you, it fails with
    /// `NOT_FOUND`, as if it did not exist.
    async fn reorder(&self, ctx: &Context<'_>, id: Uuid) -> Result<OrderDto> {
        let order = self
            .use_cases
            .reorder
            .execute(graphql_actor(ctx), id)
            .await
            .map_err(graphql_error)?;
        Ok(order.into())
    }
}
