//! Middleware: a signed-in caller's reads go to the writers for a window
//! after they write, so that their next list shows what they wrote while
//! the replicas catch up ([ADR 0087](../../docs/adr/0087-send-a-callers-reads-to-the-writers-after-they-write.md)).
//!
//! It has two parts. [`follow_writes`] runs close to the handlers, where the
//! caller is known, and sends their reads to the writers. [`open_windows`]
//! runs outside the request's timeout, and opens their window once the
//! request is answered. A [`Follows`] in the request's extensions joins
//! them, and GraphQL's handler, which alone can tell a mutation.

use std::sync::{Arc, OnceLock};

use axum::{
    extract::{Request, State},
    http::Method,
    middleware::Next,
    response::Response,
};
use kernel::Actor;
use platform::database::{ReadYourWrites, reading_from_writer};
use uuid::Uuid;

/// The route whose `POST`s may only read: GraphQL's, where a query comes
/// in a `POST` as a mutation does. Its handler says which hold a mutation,
/// with [`Follows::writes`].
pub const GRAPHQL_PATH: &str = "/graphql";

/// What a request that may write says so with, so that its caller's window
/// opens once it is answered. [`open_windows`] puts it in the request's
/// extensions where windows are kept: a request without one reads from the
/// replicas, whatever it writes.
#[derive(Debug, Clone)]
pub struct Follows {
    windows: ReadYourWrites,
    /// Whose window the request opens, once it may write.
    opens: Arc<OnceLock<Uuid>>,
}

impl Follows {
    /// Says that the request may write, as `caller`, and answers whether it
    /// must then read from the writers itself, so that what it reads once it
    /// has written shows the write. Not for an anonymous caller, who has no
    /// id to keep a window under.
    pub fn writes(&self, caller: &Actor) -> bool {
        let Some(principal) = caller.principal_id() else {
            return false;
        };
        // A request has one caller: said twice, it is the same one.
        self.opens.get_or_init(|| principal);
        true
    }

    /// Whether `caller`'s window is open, or cannot be asked about.
    async fn must_read_writer(&self, caller: &Actor) -> bool {
        match caller.principal_id() {
            Some(principal) => self.windows.must_read_writer(principal).await,
            None => false,
        }
    }
}

/// Opens a signed-in caller's window once a request of theirs that may have
/// written ([`Follows::writes`]) is answered, unless it was refused (4xx),
/// as a request is before it writes anything. A success may have written,
/// and so may a server error, after a write that stays: the 503 of a
/// request that ran out of time is one.
///
/// The answer waits for the window, so that the caller's next request finds
/// it open, and it waits outside the request's timeout. Inside, a cache
/// that took its time could use up what was left of it, and turn the answer
/// to a write that was saved into a 503: a client that then tried again
/// would write twice.
///
/// It does nothing without `windows`, which [`Resources::read_your_writes`]
/// leaves out where no module reads a replica, and where the setting is 0:
/// nothing asks a cache then.
///
/// [`Resources::read_your_writes`]: platform::resources::Resources::read_your_writes
pub async fn open_windows(
    State(windows): State<Option<ReadYourWrites>>,
    mut request: Request,
    next: Next,
) -> Response {
    let Some(windows) = windows else {
        return next.run(request).await;
    };
    let follows = Follows {
        windows,
        opens: Arc::default(),
    };
    request.extensions_mut().insert(follows.clone());
    let response = next.run(request).await;
    if let Some(&caller) = follows.opens.get()
        && !response.status().is_client_error()
    {
        follows.windows.wrote(caller).await;
    }
    response
}

/// Sends a signed-in caller's reads to the writers while their window is
/// open, and those of a request of theirs that may write ([`may_write`]),
/// so that what it reads once it has written shows the write. GraphQL's
/// handler does the same for a mutation, whose answer may hold lists. The
/// operations batched with it read from the writers as well, but run beside
/// it, so they may not see its write.
///
/// Only the caller's own window is asked about: other callers' reads still
/// go to the replicas, and an anonymous caller, who has no id to keep a
/// window under, reads there too.
pub async fn follow_writes(request: Request, next: Next) -> Response {
    let extensions = request.extensions();
    let (Some(follows), Some(caller)) = (extensions.get::<Follows>(), extensions.get::<Actor>())
    else {
        return next.run(request).await;
    };
    let from_writer = if may_write(request.method(), request.uri().path()) {
        follows.writes(caller)
    } else {
        follows.must_read_writer(caller).await
    };
    if from_writer {
        reading_from_writer(next.run(request)).await
    } else {
        next.run(request).await
    }
}

/// Whether a request may write, as its method and path say: one with any
/// method but the safe ones, `GET`, `HEAD`, `OPTIONS` and `TRACE`, except
/// on [`GRAPHQL_PATH`], whose handler says ([`Follows::writes`]).
fn may_write(method: &Method, path: &str) -> bool {
    !method.is_safe() && path != GRAPHQL_PATH
}

#[cfg(test)]
mod tests {
    use std::{future::pending, num::NonZeroU32, time::Duration};

    use axum::{
        Extension, Router,
        body::Body,
        http::StatusCode,
        middleware,
        response::IntoResponse as _,
        routing::{get, post},
    };
    use http_body_util::BodyExt as _;
    use platform::{
        cache::MemoryCache,
        database::{self, Database},
    };
    use tower::ServiceExt as _;

    use super::*;

    const ADA: Uuid = Uuid::from_u128(1);
    const GRACE: Uuid = Uuid::from_u128(2);

    /// Windows long enough to outlast any test.
    fn windows() -> ReadYourWrites {
        ReadYourWrites::new(Arc::new(MemoryCache::default()), Duration::from_secs(60))
    }

    /// `routes`, following their callers' writes as [`crate::App`] has every
    /// route do: `windows` open outside a timeout of a second.
    fn following(routes: Router, windows: Option<ReadYourWrites>) -> Router {
        let time_out = async |request: Request, next: Next| {
            tokio::time::timeout(Duration::from_secs(1), next.run(request))
                .await
                .unwrap_or_else(|_| StatusCode::SERVICE_UNAVAILABLE.into_response())
        };
        routes
            .route_layer(middleware::from_fn(follow_writes))
            .layer(middleware::from_fn(time_out))
            .layer(middleware::from_fn_with_state(windows, open_windows))
    }

    /// Sends an empty request as `caller`, as `auth::resolve_actor` leaves
    /// theirs.
    async fn send(app: &Router, caller: Actor, method: Method, path: &str) -> Response {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())
            .expect("a request");
        request.extensions_mut().insert(caller);
        app.clone().oneshot(request).await.expect("an answer")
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

    #[tokio::test]
    async fn a_request_that_may_have_written_opens_the_window_unless_it_was_refused() {
        for (status, opens) in [
            (StatusCode::OK, true),
            (StatusCode::CREATED, true),
            (StatusCode::NO_CONTENT, true),
            (StatusCode::INTERNAL_SERVER_ERROR, true),
            (StatusCode::SERVICE_UNAVAILABLE, true),
            (StatusCode::BAD_REQUEST, false),
            (StatusCode::UNAUTHORIZED, false),
            (StatusCode::FORBIDDEN, false),
            (StatusCode::NOT_FOUND, false),
            (StatusCode::CONFLICT, false),
            (StatusCode::PAYLOAD_TOO_LARGE, false),
            (StatusCode::UNPROCESSABLE_ENTITY, false),
            (StatusCode::TOO_MANY_REQUESTS, false),
        ] {
            let windows = windows();
            let answer = move || async move { status };
            let query = answer;
            let mutation = move |Extension(follows): Extension<Follows>,
                                 Extension(caller): Extension<Actor>| async move {
                assert!(follows.writes(&caller), "a mutation reads the writers");
                status
            };
            for (what, handler, method, opens) in [
                ("a read", get(answer), Method::GET, false),
                ("a write", post(answer), Method::POST, opens),
            ] {
                let app = following(
                    Router::new().route("/orders", handler),
                    Some(windows.clone()),
                );
                assert_eq!(
                    send(&app, Actor::user(ADA), method, "/orders")
                        .await
                        .status(),
                    status
                );
                assert_eq!(
                    windows.must_read_writer(ADA).await,
                    opens,
                    "{what}: {status}"
                );
            }
            for (what, handler, opens) in [
                ("a query", post(query), false),
                ("a mutation", post(mutation), opens),
            ] {
                let app = following(
                    Router::new().route(GRAPHQL_PATH, handler),
                    Some(windows.clone()),
                );
                send(&app, Actor::user(GRACE), Method::POST, GRAPHQL_PATH).await;
                assert_eq!(
                    windows.must_read_writer(GRACE).await,
                    opens,
                    "{what}: {status}"
                );
            }
        }
    }

    #[tokio::test]
    async fn a_mutation_reads_the_writers_only_where_its_caller_has_windows() {
        let reads_the_writers = async |windows: Option<ReadYourWrites>, caller: Actor| {
            let handler = |follows: Option<Extension<Follows>>,
                           Extension(caller): Extension<Actor>| async move {
                match follows.is_some_and(|Extension(follows)| follows.writes(&caller)) {
                    true => StatusCode::OK,
                    false => StatusCode::NO_CONTENT,
                }
            };
            let app = following(Router::new().route(GRAPHQL_PATH, post(handler)), windows);
            send(&app, caller, Method::POST, GRAPHQL_PATH)
                .await
                .status()
                == StatusCode::OK
        };

        assert!(reads_the_writers(Some(windows()), Actor::user(ADA)).await);
        assert!(
            !reads_the_writers(None, Actor::user(ADA)).await,
            "no windows are kept"
        );
        assert!(
            !reads_the_writers(Some(windows()), Actor::anonymous()).await,
            "an anonymous caller has none"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_that_runs_out_of_time_opens_the_window_once_it_may_have_written() {
        let windows = windows();
        let never = || pending::<StatusCode>();
        let mutation = |Extension(follows): Extension<Follows>,
                        Extension(caller): Extension<Actor>| async move {
            follows.writes(&caller);
            pending::<StatusCode>().await
        };
        let app = following(
            Router::new()
                .route("/orders", get(never).post(never))
                .route(GRAPHQL_PATH, post(mutation)),
            Some(windows.clone()),
        );

        for (caller, method, path, opens) in [
            (ADA, Method::GET, "/orders", false),
            (ADA, Method::POST, "/orders", true),
            (GRACE, Method::POST, GRAPHQL_PATH, true),
        ] {
            let response = send(&app, Actor::user(caller), method.clone(), path).await;
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(
                windows.must_read_writer(caller).await,
                opens,
                "{method} {path}"
            );
        }
    }

    #[tokio::test]
    async fn a_callers_requests_read_the_writer_as_they_write_and_while_their_window_is_open() {
        // Pools that connect on first use, which these never are: the
        // route only names the host of the one it would read.
        let pool = |host: &str| {
            database::pool(&format!("postgres://{host}/app"), NonZeroU32::MIN, 0)
                .expect("a valid URL")
        };
        let database = Database::new(pool("writer"), pool("replica"));
        let read = move || {
            let database = database.clone();
            async move {
                let pool = database.reader().pool();
                pool.connect_options().get_host().to_owned()
            }
        };
        let app = following(
            Router::new().route("/orders", get(read.clone()).post(read)),
            Some(windows()),
        );
        let reads_from = async |caller: Uuid, method: Method| {
            let response = send(&app, Actor::user(caller), method, "/orders").await;
            let body = response.into_body().collect().await.expect("a body");
            String::from_utf8(body.to_bytes().to_vec()).expect("a host")
        };

        assert_eq!(
            reads_from(ADA, Method::GET).await,
            "replica",
            "before she writes"
        );
        assert_eq!(
            reads_from(ADA, Method::POST).await,
            "writer",
            "a request that may write reads the writer itself"
        );
        assert_eq!(
            reads_from(ADA, Method::GET).await,
            "writer",
            "and so do her next, while her window is open"
        );
        assert_eq!(
            reads_from(GRACE, Method::GET).await,
            "replica",
            "another caller's still read the replica"
        );
    }
}
