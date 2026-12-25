//! GraphQL fields that cost something real to run: a password hash, an
//! email sent, or a write for each of a user's sessions.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use async_graphql::{Context, Guard, Result};
use kernel::AppError;

use crate::graphql_error;

/// Guards a GraphQL field that hashes or checks a password, sends an email,
/// or ends every other session of a user, with a write for each: one HTTP
/// request may run one such field. Without it, aliases and batches would
/// let a single request try many passwords, send many emails, or repeat
/// those writes many times, past a rate limit that counts requests. Over
/// REST, each request already makes one call.
///
/// Put it on the field: `#[graphql(guard = "Costly")]`. `framework` gives
/// every `POST /graphql` request its own [`CostlyCalls`]. A guarded field
/// run without one fails, so no other way of running the schema skips the
/// limit.
pub struct Costly;

/// Whether an HTTP request has run its one costly field. `framework` puts a
/// new one in the data of every operation of a request, so a batch's
/// operations share it.
#[derive(Debug, Clone, Default)]
pub struct CostlyCalls(Arc<AtomicBool>);

impl CostlyCalls {
    /// True the first time, on any clone; false after.
    fn take(&self) -> bool {
        !self.0.swap(true, Ordering::Relaxed)
    }
}

impl Guard for Costly {
    fn check(&self, ctx: &Context<'_>) -> impl Future<Output = Result<()>> + Send {
        let checked = match ctx.data_opt::<CostlyCalls>() {
            Some(calls) if calls.take() => Ok(()),
            Some(_) => Err(graphql_error(AppError::too_large(
                "graphql.too_many_costly_fields",
                "a request may run one costly field, such as one that checks a password or \
                 sends an email; send each in a request of its own",
            ))),
            None => Err(graphql_error(AppError::internal(
                "a costly field ran without `CostlyCalls` in the request's data",
            ))),
        };
        std::future::ready(checked)
    }
}

#[cfg(test)]
mod tests {
    use async_graphql::{EmptyMutation, EmptySubscription, Object, Request, Schema};
    use serde_json::json;

    use super::*;

    struct Query;

    #[Object]
    impl Query {
        #[graphql(guard = "Costly")]
        async fn costly(&self) -> bool {
            true
        }
    }

    fn schema() -> Schema<Query, EmptyMutation, EmptySubscription> {
        Schema::new(Query, EmptyMutation, EmptySubscription)
    }

    #[tokio::test]
    async fn a_request_runs_one_costly_field() {
        let response = schema()
            .execute(Request::new("{ a: costly b: costly }").data(CostlyCalls::default()))
            .await
            .into_result()
            .expect_err("the second field is refused");

        assert_eq!(response.len(), 1);
        let extensions = serde_json::to_value(&response[0].extensions).expect("serializable");
        assert_eq!(
            extensions["reason"],
            json!("graphql.too_many_costly_fields")
        );
    }

    #[tokio::test]
    async fn the_operations_of_a_batch_share_one() {
        let calls = CostlyCalls::default();
        let schema = schema();

        let first = schema
            .execute(Request::new("{ costly }").data(calls.clone()))
            .await;
        let second = schema.execute(Request::new("{ costly }").data(calls)).await;

        assert!(first.is_ok());
        assert!(second.is_err());
    }

    #[tokio::test]
    async fn a_costly_field_fails_without_its_counter() {
        let response = schema().execute(Request::new("{ costly }")).await;

        assert!(response.is_err(), "no limit, no field");
    }
}
