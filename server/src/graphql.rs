use access_api::{AccessMutation, AccessQuery};
use async_graphql::{BatchRequest, EmptySubscription, MergedObject, Schema};
use audit_api::AuditQuery;
use features_api::{FeaturesMutation, FeaturesQuery};
use files_api::{FilesMutation, FilesQuery};
use identity_api::{IdentityMutation, IdentityQuery};
use jobs_api::{JobsMutation, JobsQuery};
use kernel::AppError;
use orders_api::{OrdersMutation, OrdersQuery};
use users_api::{UsersMutation, UsersQuery};

use crate::Modules;

/// The GraphQL `Query` root: each module contributes its own fields.
#[derive(MergedObject)]
pub struct Query(
    UsersQuery,
    OrdersQuery,
    FilesQuery,
    FeaturesQuery,
    AccessQuery,
    IdentityQuery,
    JobsQuery,
    AuditQuery,
);

/// The GraphQL `Mutation` root: each module contributes its own fields.
#[derive(MergedObject)]
pub struct Mutation(
    IdentityMutation,
    UsersMutation,
    OrdersMutation,
    FilesMutation,
    FeaturesMutation,
    AccessMutation,
    JobsMutation,
);

pub type AppSchema = Schema<Query, Mutation, EmptySubscription>;

/// The most operations one `POST /graphql` may hold. Each runs within the
/// depth and complexity limits below, so a batch multiplies them.
pub const MAX_BATCH: usize = 10;

/// Reads the body of `POST /graphql`: one operation, or a batch of up to
/// [`MAX_BATCH`], as JSON. Multipart is not read: no field takes a file.
///
/// The caller has already limited the body's size, as `web::Bytes` does.
pub async fn read_operations(body: &[u8]) -> Result<BatchRequest, AppError> {
    let operations = async_graphql::http::receive_batch_json(body)
        .await
        .map_err(|err| AppError::validation("request.invalid_body", err.to_string()))?;
    match &operations {
        BatchRequest::Batch(batch) if batch.len() > MAX_BATCH => Err(AppError::too_large(
            "graphql.batch_too_long",
            format!("a batch may hold up to {MAX_BATCH} operations"),
        )),
        _ => Ok(operations),
    }
}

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
            IdentityQuery::new(modules.identity.clone()),
            JobsQuery::new(modules.jobs.clone()),
            AuditQuery::new(modules.audit.clone()),
        ),
        Mutation(
            IdentityMutation::new(modules.identity.clone()),
            UsersMutation::new(modules.users.clone()),
            OrdersMutation::new(modules.orders.clone()),
            FilesMutation::new(modules.files.clone()),
            FeaturesMutation::new(modules.features.clone()),
            AccessMutation::new(modules.access.clone()),
            JobsMutation::new(modules.jobs.clone()),
        ),
        EmptySubscription,
    )
    // Cheap protection against abusive queries. Raise them, or MAX_BATCH,
    // when a real client needs more.
    .limit_depth(10)
    .limit_complexity(1_000)
    .extension(web::NullableIntPropagation)
    .finish()
}
