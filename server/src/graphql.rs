use async_graphql::{EmptySubscription, MergedObject, Schema};
use orders_api::{OrdersMutation, OrdersQuery};
use users_api::{UsersMutation, UsersQuery};

use crate::Modules;

/// The GraphQL `Query` root: each module contributes its own fields.
#[derive(MergedObject)]
pub struct Query(UsersQuery, OrdersQuery);

/// The GraphQL `Mutation` root: each module contributes its own fields.
#[derive(MergedObject)]
pub struct Mutation(UsersMutation, OrdersMutation);

pub type AppSchema = Schema<Query, Mutation, EmptySubscription>;

/// Builds the schema. Field names must be unique across modules.
///
/// `server/schema.graphql` is a snapshot of the result. A test fails when
/// they differ; see `server/tests/api/schema.rs`.
pub fn build_schema(modules: &Modules) -> AppSchema {
    Schema::build(
        Query(
            UsersQuery::new(modules.users.clone()),
            OrdersQuery::new(modules.orders.clone()),
        ),
        Mutation(
            UsersMutation::new(modules.users.clone()),
            OrdersMutation::new(modules.orders.clone()),
        ),
        EmptySubscription,
    )
    // Cheap protection against abusive queries. Raise them when a real
    // client needs more.
    .limit_depth(10)
    .limit_complexity(1_000)
    .finish()
}
