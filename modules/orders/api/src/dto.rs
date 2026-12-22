//! The wire types, shared by REST and GraphQL so the two APIs stay identical.

use async_graphql::{ComplexObject, Enum, InputObject, SimpleObject};
use orders_application::{OrderStatus, OrderView, PlaceOrderInput};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;
use web::DateTime;

/// `PLACED` or `CANCELLED`, the same in JSON and GraphQL.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Enum, ToSchema)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
#[graphql(name = "OrderStatus")]
pub enum OrderStatusDto {
    Placed,
    Cancelled,
}

impl From<OrderStatus> for OrderStatusDto {
    fn from(status: OrderStatus) -> Self {
        match status {
            OrderStatus::Placed => Self::Placed,
            OrderStatus::Cancelled => Self::Cancelled,
        }
    }
}

/// An order.
#[derive(Debug, Clone, Serialize, SimpleObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "Order", complex)]
pub struct OrderDto {
    pub id: Uuid,
    pub customer_id: Uuid,
    /// The total, in cents. GraphQL reads it through the resolver below.
    #[graphql(skip)]
    pub total_cents: i64,
    pub status: OrderStatusDto,
    pub placed_at: DateTime,
    pub cancelled_at: Option<DateTime>,
}

#[ComplexObject]
impl OrderDto {
    /// The total, in cents.
    async fn total_cents(&self) -> async_graphql::Result<i32> {
        // An order placed now holds at most `MAX_TOTAL_CENTS`, the largest
        // `Int`. One stored before that limit, or by an earlier release
        // during a rollout, may hold more: a field error here, as the
        // GraphQL specification says, while REST sends it whole.
        web::graphql_int(self.total_cents, || {
            format!("the total of order {}", self.id)
        })
    }
}

impl From<OrderView> for OrderDto {
    fn from(order: OrderView) -> Self {
        Self {
            id: order.id,
            customer_id: order.customer_id,
            total_cents: order.total_cents,
            status: order.status.into(),
            placed_at: order.placed_at.into(),
            cancelled_at: order.cancelled_at.map(Into::into),
        }
    }
}

/// Body of `POST /api/v1/orders`, input of the `placeOrder` mutation. The
/// customer is the signed-in user. Unknown fields are refused, as GraphQL
/// refuses them: a client that still sends `customerId` learns that it is
/// not used, rather than have the order placed for the caller.
#[derive(Debug, Clone, Deserialize, InputObject, ToSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[graphql(name = "PlaceOrderInput")]
pub struct PlaceOrderRequest {
    /// The total, in cents: from 1 to 2147483647, the largest `Int`.
    pub total_cents: i64,
}

impl From<PlaceOrderRequest> for PlaceOrderInput {
    fn from(request: PlaceOrderRequest) -> Self {
        Self {
            total_cents: request.total_cents,
        }
    }
}

#[cfg(test)]
mod tests {
    use async_graphql::{
        EmptyMutation, EmptySubscription, Object, PathSegment, Schema, Value,
        connection::{Connection, Edge},
        value,
    };
    use kernel::Timestamp;
    use uuid::Uuid;

    use super::{OrderDto, OrderStatusDto};

    fn order(total_cents: i64) -> OrderDto {
        OrderDto {
            id: Uuid::nil(),
            customer_id: Uuid::nil(),
            total_cents,
            status: OrderStatusDto::Placed,
            placed_at: Timestamp::now().into(),
            cancelled_at: None,
        }
    }

    struct Query(i64);

    #[Object]
    impl Query {
        async fn order(&self) -> web::NullableIntObject<OrderDto> {
            web::NullableIntObject(order(self.0), "totalCents")
        }

        /// A page of two orders, the second of which has the total.
        async fn orders(&self) -> web::NullableIntConnection<OrderDto> {
            let mut page = Connection::new(false, false);
            page.edges.push(Edge::new(
                "1".to_owned(),
                web::NullableIntObject(order(1), "totalCents"),
            ));
            page.edges.push(Edge::new(
                "2".to_owned(),
                web::NullableIntObject(order(self.0), "totalCents"),
            ));
            web::NullableIntConnection(page)
        }
    }

    async fn total_cents(total_cents: i64) -> async_graphql::Response {
        Schema::new(Query(total_cents), EmptyMutation, EmptySubscription)
            .execute("{ order { totalCents } }")
            .await
    }

    #[tokio::test]
    async fn graphql_sends_a_total_its_int_holds() {
        let response = total_cents(i64::from(i32::MAX)).await;

        assert!(response.errors.is_empty(), "{:?}", response.errors);
        assert_eq!(
            response.data,
            value!({ "order": { "totalCents": 2_147_483_647 } })
        );
    }

    #[tokio::test]
    async fn a_stored_total_graphqls_int_cannot_hold_is_a_field_error() {
        let over = i64::from(i32::MAX) + 1;

        let response = total_cents(over).await;

        assert_eq!(
            response.data,
            value!({ "order": null }),
            "never a number the Int cannot hold"
        );
        let [error] = response.errors.as_slice() else {
            panic!("one error: {:?}", response.errors);
        };
        assert_eq!(
            error.path,
            [
                PathSegment::Field("order".to_owned()),
                PathSegment::Field("totalCents".to_owned())
            ]
        );
        assert_eq!(error.message, "internal error");
        let extensions = error.extensions.as_ref().expect("extensions");
        assert_eq!(
            extensions.get("code"),
            Some(&value!("INTERNAL_SERVER_ERROR"))
        );
        // In a page, that order alone comes back null: the rest stands.
        let page = Schema::new(Query(over), EmptyMutation, EmptySubscription)
            .execute(
                "{ orders { edges { node { status totalCents } } nodes { status totalCents } } }",
            )
            .await;
        assert_eq!(
            page.data,
            value!({ "orders": { "edges": [
                { "node": { "status": "PLACED", "totalCents": 1 } },
                { "node": null },
            ], "nodes": [{ "status": "PLACED", "totalCents": 1 }, null] } })
        );
        assert_eq!(page.errors.len(), 2, "{:?}", page.errors);
        let field = |name: &str| PathSegment::Field(name.to_owned());
        for expected in [
            vec![
                field("orders"),
                field("edges"),
                PathSegment::Index(1),
                field("node"),
                field("totalCents"),
            ],
            vec![
                field("orders"),
                field("nodes"),
                PathSegment::Index(1),
                field("totalCents"),
            ],
        ] {
            assert!(
                page.errors.iter().any(|error| error.path == expected),
                "{:?}",
                page.errors
            );
        }
        // REST, which serializes the same type, sends it whole.
        let Value::Object(rest) = async_graphql::to_value(order(over)).expect("serializable")
        else {
            panic!("an object");
        };
        assert_eq!(rest.get("totalCents"), Some(&value!(2_147_483_648_i64)));
    }
}
