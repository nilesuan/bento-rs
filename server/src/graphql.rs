use access_api::{AccessMutation, AccessQuery};
use async_graphql::{EmptySubscription, MergedObject, Schema};
use features_api::{FeaturesMutation, FeaturesQuery};
use files_api::{FilesMutation, FilesQuery};
use identity_api::IdentityMutation;
use jobs_api::{JobsMutation, JobsQuery};
use orders_api::{OrdersMutation, OrdersQuery};
use users_api::UsersQuery;

use crate::Modules;

/// The GraphQL `Query` root: each module contributes its own fields.
#[derive(MergedObject)]
pub struct Query(
    UsersQuery,
    OrdersQuery,
    FilesQuery,
    FeaturesQuery,
    AccessQuery,
    JobsQuery,
);

/// The GraphQL `Mutation` root: each module contributes its own fields.
#[derive(MergedObject)]
pub struct Mutation(
    IdentityMutation,
    OrdersMutation,
    FilesMutation,
    FeaturesMutation,
    AccessMutation,
    JobsMutation,
);

pub type AppSchema = Schema<Query, Mutation, EmptySubscription>;

/// Builds the schema. Field names must be unique across modules.
///
/// Resolvers find the caller with `web::graphql_actor`: the `/graphql`
/// handler in `app.rs` adds it to every request's data.
///
/// `server/schema.graphql` is a snapshot of the result. A test fails when
/// they differ; see `server/tests/api/schema.rs`.
pub fn build_schema(modules: &Modules) -> AppSchema {
    Schema::build(
        Query(
            UsersQuery::new(modules.users.clone()),
            OrdersQuery::new(modules.orders.clone()),
            FilesQuery::new(modules.files.clone()),
            FeaturesQuery::new(modules.features.clone()),
            AccessQuery::new(modules.access.clone()),
            JobsQuery::new(modules.jobs.clone()),
        ),
        Mutation(
            IdentityMutation::new(modules.identity.clone()),
            OrdersMutation::new(modules.orders.clone()),
            FilesMutation::new(modules.files.clone()),
            FeaturesMutation::new(modules.features.clone()),
            AccessMutation::new(modules.access.clone()),
            JobsMutation::new(modules.jobs.clone()),
        ),
        EmptySubscription,
    )
    // Cheap protection against abusive queries. Raise them when a real
    // client needs more.
    .limit_depth(10)
    .limit_complexity(1_000)
    .finish()
}
