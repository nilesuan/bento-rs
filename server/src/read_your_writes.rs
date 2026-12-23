//! Middleware: a signed-in caller's reads go to the writers for a window
//! after they write, so that their next list shows what they wrote while
//! the replicas catch up ([ADR 0087](../../docs/adr/0087-send-a-callers-reads-to-the-writers-after-they-write.md)).

use axum::{
    extract::{Request, State},
    http::Method,
    middleware::Next,
    response::Response,
};
use kernel::Actor;
use platform::database::{ReadYourWrites, reading_from_writer};

/// The route whose `POST`s may only read: GraphQL's, where a query comes
/// in a `POST` as a mutation does. Its handler says which held a mutation,
/// with [`Wrote`].
pub const GRAPHQL_PATH: &str = "/graphql";

/// Put in a request's extensions by [`follow_writes`] when it follows its
/// caller's writes. The handler of a request that may write though its
/// method does not say so, a `POST /graphql` that holds a mutation, then
/// has it read from the writers, as the middleware does with the others.
/// Without it, as where no windows are kept, that request reads from the
/// replicas, as every other does.
#[derive(Debug, Clone, Copy)]
pub struct FollowsWrites;

/// Put in a response's extensions by a handler whose request may have
/// written though its method does not say so: a `POST /graphql` that held
/// a mutation.
#[derive(Debug, Clone, Copy)]
pub struct Wrote;

/// Sends a signed-in caller's reads to the writers while their window is
/// open, and opens it after each request of theirs that may have written
/// ([`may_write`], [`opens_window`]). A request that may write reads from
/// the writers too, so that what it reads once it has written shows the
/// write, as a mutation's answer does: GraphQL's handler sees to that
/// ([`FollowsWrites`]). The operations batched with a mutation read from
/// the writers as well, but run beside it, so they may not see its write.
///
/// It does nothing for an anonymous caller, who has no id to keep a window
/// under, or without `windows`, which [`Resources::read_your_writes`] leaves
/// out where no module reads a replica: nothing asks a cache then. Only the
/// caller's own window is asked about: other callers' reads still go to
/// the replicas. A request that runs out of time opens none.
///
/// [`Resources::read_your_writes`]: platform::resources::Resources::read_your_writes
pub async fn follow_writes(
    State(windows): State<Option<ReadYourWrites>>,
    mut request: Request,
    next: Next,
) -> Response {
    let caller = request
        .extensions()
        .get::<Actor>()
        .and_then(Actor::principal_id);
    let (Some(windows), Some(caller)) = (windows, caller) else {
        return next.run(request).await;
    };
    request.extensions_mut().insert(FollowsWrites);
    let writes = may_write(request.method(), request.uri().path());
    let response = if writes || windows.must_read_writer(caller).await {
        reading_from_writer(next.run(request)).await
    } else {
        next.run(request).await
    };
    if opens_window(writes, &response) {
        windows.wrote(caller).await;
    }
    response
}

/// Whether a request may write, as its method and path say: one with any
/// method but the safe ones, `GET`, `HEAD`, `OPTIONS` and `TRACE`, except
/// on [`GRAPHQL_PATH`], whose handler says ([`Wrote`]).
fn may_write(method: &Method, path: &str) -> bool {
    !method.is_safe() && path != GRAPHQL_PATH
}

/// Whether a request that `may_write`, answered with `response`, opens its
/// caller's window: when it may write, or its handler says it did, unless
/// it was refused (4xx), as a request is before it writes anything. A
/// success may have written, and so may a server error, after a write that
/// stays.
fn opens_window(may_write: bool, response: &Response) -> bool {
    (may_write || response.extensions().get::<Wrote>().is_some())
        && !response.status().is_client_error()
}

#[cfg(test)]
mod tests {
    use std::{num::NonZeroU32, sync::Arc, time::Duration};

    use axum::{
        Extension, Router,
        body::Body,
        http::StatusCode,
        middleware,
        routing::{get, post},
    };
    use http_body_util::BodyExt as _;
    use platform::{
        cache::MemoryCache,
        database::{self, Database},
    };
    use tower::ServiceExt as _;
    use uuid::Uuid;

    use super::*;

    fn response(status: StatusCode, wrote: bool) -> Response {
        let mut response = Response::new(axum::body::Body::empty());
        *response.status_mut() = status;
        if wrote {
            response.extensions_mut().insert(Wrote);
        }
        response
    }

    #[test]
    fn a_request_may_write_unless_its_method_is_safe_or_it_is_graphqls() {
        for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
            assert!(may_write(&method, "/api/v1/orders"), "{method}");
            assert!(!may_write(&method, GRAPHQL_PATH), "{method} /graphql");
        }
        for method in [Method::GET, Method::HEAD, Method::OPTIONS, Method::TRACE] {
            assert!(!may_write(&method, "/api/v1/orders"), "{method}");
        }
        assert!(may_write(&Method::POST, "/graphql/"), "not GraphQL's route");
    }

    #[test]
    fn a_request_that_may_have_written_opens_the_window_unless_it_was_refused() {
        for status in [
            StatusCode::OK,
            StatusCode::CREATED,
            StatusCode::NO_CONTENT,
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::SERVICE_UNAVAILABLE,
        ] {
            assert!(opens_window(true, &response(status, false)), "{status}");
            assert!(opens_window(false, &response(status, true)), "{status}");
            assert!(!opens_window(false, &response(status, false)), "{status}");
        }
        for status in [
            StatusCode::BAD_REQUEST,
            StatusCode::UNAUTHORIZED,
            StatusCode::FORBIDDEN,
            StatusCode::NOT_FOUND,
            StatusCode::CONFLICT,
            StatusCode::PAYLOAD_TOO_LARGE,
            StatusCode::UNPROCESSABLE_ENTITY,
            StatusCode::TOO_MANY_REQUESTS,
        ] {
            assert!(!opens_window(true, &response(status, false)), "{status}");
            assert!(!opens_window(false, &response(status, true)), "{status}");
        }
    }

    #[tokio::test]
    async fn graphqls_handler_is_told_that_writes_are_followed_only_where_their_caller_has_windows()
    {
        let told = async |windows: Option<ReadYourWrites>, caller: Actor| {
            let handler = |follows: Option<Extension<FollowsWrites>>| async move {
                match follows {
                    Some(_) => StatusCode::OK,
                    None => StatusCode::NO_CONTENT,
                }
            };
            let app = Router::new()
                .route(GRAPHQL_PATH, post(handler))
                .layer(middleware::from_fn_with_state(windows, follow_writes));
            let mut request = Request::post(GRAPHQL_PATH)
                .body(Body::empty())
                .expect("a request");
            request.extensions_mut().insert(caller);
            let answer = app.oneshot(request).await.expect("an answer");
            answer.status() == StatusCode::OK
        };
        let windows =
            ReadYourWrites::new(Arc::new(MemoryCache::default()), Duration::from_secs(60));
        let ada = Actor::user(Uuid::from_u128(1));

        assert!(told(Some(windows.clone()), ada.clone()).await);
        assert!(!told(None, ada).await, "no windows are kept");
        assert!(
            !told(Some(windows), Actor::anonymous()).await,
            "an anonymous caller has none"
        );
    }

    #[tokio::test]
    async fn a_callers_requests_read_the_writer_as_they_write_and_while_their_window_is_open() {
        // Pools that connect on first use, which these never are: the
        // route only names the host of the one it would read.
        let pool = |host: &str| {
            database::pool(&format!("postgres://{host}/app"), NonZeroU32::MIN).expect("a valid URL")
        };
        let database = Database::new(pool("writer"), pool("replica"));
        let read = move || {
            let database = database.clone();
            async move { database.reader().connect_options().get_host().to_owned() }
        };
        let windows =
            ReadYourWrites::new(Arc::new(MemoryCache::default()), Duration::from_secs(60));
        let app = Router::new()
            .route("/orders", get(read.clone()).post(read))
            .layer(middleware::from_fn_with_state(Some(windows), follow_writes));
        // As `auth::resolve_actor` leaves a signed-in caller's request.
        let reads_from = |caller: Uuid, method: Method| {
            let mut request = axum::http::Request::builder()
                .method(method)
                .uri("/orders")
                .body(Body::empty())
                .expect("a request");
            request.extensions_mut().insert(Actor::user(caller));
            let app = app.clone();
            async move {
                let response = app.oneshot(request).await.expect("an answer");
                let body = response.into_body().collect().await.expect("a body");
                String::from_utf8(body.to_bytes().to_vec()).expect("a host")
            }
        };
        let (ada, grace) = (Uuid::from_u128(1), Uuid::from_u128(2));

        assert_eq!(
            reads_from(ada, Method::GET).await,
            "replica",
            "before she writes"
        );
        assert_eq!(
            reads_from(ada, Method::POST).await,
            "writer",
            "a request that may write reads the writer itself"
        );
        assert_eq!(
            reads_from(ada, Method::GET).await,
            "writer",
            "and so do her next, while her window is open"
        );
        assert_eq!(
            reads_from(grace, Method::GET).await,
            "replica",
            "another caller's still read the replica"
        );
    }
}
