//! A server whose database has more to do than it can take says so, and is not
//! taken for a broken one (ADR 0248): with every connection of a pool in use,
//! as while a table is locked, a request hears 503 `request.server_busy` once
//! it has waited for one, over REST, over GraphQL and at the token endpoint,
//! and is told when to come back if it has written nothing. What is broken
//! stays a 500, logged as an error. Ignored by default, like the contracts'
//! Postgres runs.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

#[path = "support/database.rs"]
mod database;

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use std::{num::NonZeroUsize, sync::Arc, time::Duration};

    use axum::{
        Router,
        body::Body,
        http::{Method, Request, StatusCode, header},
    };
    use files_infrastructure::InMemoryBlobStore;
    use framework::{App, ClientIp, Health, RequestLimits, Settings, files::FileLimits};
    use http_body_util::BodyExt as _;
    use jobs_infrastructure::InMemoryJobQueue;
    use kernel::{SystemClock, testing::TracedErrors};
    use notifications_infrastructure::InMemoryMailbox;
    use platform::{
        config::Config,
        database,
        resources::{Opening, Resources},
    };
    use serde_json::{Value, json};
    use sqlx::{Connection as _, PgConnection, PgPool, Postgres, pool::PoolConnection};
    use tower::ServiceExt as _;

    use super::database::Database;

    const LIST: &str = "{ orders { nodes { id } } }";
    const PLACE: &str = "mutation { placeOrder(input: { totalCents: 700 }) { id } }";

    /// The app on two databases, one of the module `orders` alone, so that a
    /// request can find its caller, and no connection for its order.
    struct TestApp {
        router: Router,
        resources: Arc<Resources>,
    }

    /// What came back: the status, `Retry-After` and the body.
    #[derive(Debug)]
    struct Answer {
        status: StatusCode,
        retry_after: Option<String>,
        body: Value,
    }

    impl Answer {
        /// The code of a problem, or of an OAuth error.
        fn code(&self) -> &str {
            let code = self.body.get("code").or_else(|| self.body.get("error"));
            code.and_then(Value::as_str).unwrap_or_default()
        }

        fn is(&self, status: StatusCode, code: &str, retry_after: Option<&str>) {
            assert_eq!(
                (self.status, self.code(), self.retry_after.as_deref()),
                (status, code, retry_after),
                "{self:?}"
            );
        }
    }

    /// The extensions of the one error of `answer`, GraphQL's.
    fn extensions(answer: &Value) -> Value {
        let errors = answer["errors"].as_array().expect("errors");
        assert_eq!(errors.len(), 1, "{answer}");
        errors[0]["extensions"].clone()
    }

    impl TestApp {
        async fn start(shared: &Database, orders: &Database) -> Self {
            let variables = [
                ("DATABASE_URL", shared.url.as_str()),
                ("ORDERS_DATABASE_URL", orders.url.as_str()),
                ("DATABASE_MAX_CONNECTIONS", "2"),
            ];
            let program = server::program();
            let config = Config::from_lookup("tests", &program.module_names(), |name| {
                let set = variables.iter().find(|(variable, _)| *variable == name);
                set.map(|(_, value)| (*value).to_owned())
            })
            .expect("a valid configuration");
            // It runs the migrations next.
            let migrates = true;
            let resources = Resources::connect(&config, migrates, Opening::OnFirstUse)
                .await
                .expect("the databases");
            for (module, migrator) in program.migrations() {
                let module = resources.module(module).expect("a module");
                database::migrate(module.database.writer().pool(), &[migrator])
                    .await
                    .expect("the schema");
            }
            let modules = program
                .postgres(
                    &resources,
                    Arc::new(InMemoryMailbox::default()),
                    Some(Arc::new(InMemoryBlobStore::default())),
                    Arc::new(InMemoryJobQueue::default()),
                    &Settings::for_tests(),
                    Arc::new(SystemClock),
                )
                .await
                .expect("the modules start");
            let resources = Arc::new(resources);
            let router = App {
                modules,
                health: Health::new(Some(resources.clone()), Vec::new()),
                request_timeout: Duration::from_secs(30),
                client_ip: ClientIp::Peer,
                files: Some(FileLimits {
                    max_bytes: 1024 * 1024,
                    max_uploads: NonZeroUsize::MIN,
                    max_downloads: NonZeroUsize::MIN,
                }),
                cors_allowed_origins: Vec::new(),
                graphql: true,
                graphiql: false,
                introspection: false,
                openapi: false,
                allowed_hosts: Vec::new(),
                request_limits: RequestLimits::off(),
                read_your_writes: resources.read_your_writes(),
            }
            .router();
            Self { router, resources }
        }

        /// The pool that `module` writes with.
        fn pool(&self, module: &str) -> PgPool {
            let module = self.resources.module(module).expect("a module");
            module.database.writer().pool().clone()
        }

        /// Takes every connection that `module` may have, as long queries do.
        async fn hold_all(&self, module: &str) -> Vec<PoolConnection<Postgres>> {
            let pool = self.pool(module);
            let mut held = Vec::new();
            for _ in 0..pool.options().get_max_connections() {
                held.push(pool.acquire().await.expect("a connection"));
            }
            held
        }

        async fn send(&self, request: Request<Body>) -> Answer {
            let answered = self.router.clone().oneshot(request).await;
            let response = answered.expect("a response");
            let status = response.status();
            let retry_after = response.headers().get(header::RETRY_AFTER);
            let retry_after =
                retry_after.map(|wait| wait.to_str().expect("visible ASCII").to_owned());
            let body = response.into_body().collect().await.expect("a body");
            Answer {
                status,
                retry_after,
                body: serde_json::from_slice(&body.to_bytes()).expect("a JSON body"),
            }
        }

        async fn call(
            &self,
            method: Method,
            uri: &str,
            token: &str,
            body: Option<Value>,
        ) -> Answer {
            let request = Request::builder()
                .method(method)
                .uri(uri)
                .header(header::AUTHORIZATION, format!("Bearer {token}"));
            let request = match body {
                Some(body) => request
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string())),
                None => request.body(Body::empty()),
            };
            self.send(request.expect("a request")).await
        }

        /// A service account's request for a token.
        async fn ask_for_a_token(&self) -> Answer {
            let form = format!(
                "grant_type=client_credentials&client_id={}&client_secret=no",
                uuid::Uuid::nil()
            );
            let request = Request::post("/api/v1/auth/token")
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .body(Body::from(form));
            self.send(request.expect("a request")).await
        }

        /// Signs a user up, and returns their access token.
        async fn sign_up(&self) -> String {
            let body = json!({
                "email": "ada@example.com",
                "name": "Ada Lovelace",
                "password": "correct horse battery staple",
            });
            let request = Request::post("/api/v1/auth/sign-up")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body.to_string()));
            let session = self.send(request.expect("a request")).await;
            assert_eq!(session.status, StatusCode::CREATED, "{session:?}");
            let token = session.body["accessToken"].as_str();
            token.expect("a token").to_owned()
        }
    }

    /// Runs `test` on this thread alone, whose errors a [`TracedErrors`]
    /// catches.
    fn run(test: impl Future<Output = ()>) {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("a runtime")
            .block_on(test);
    }

    fn admin_url() -> String {
        std::env::var("DATABASE_URL").expect("DATABASE_URL is set")
    }

    /// The first requests wait for the table, each with a connection, and the
    /// others for one of those. They wait for as long as it is locked here: by
    /// default they give up after 2 seconds, and their connections are free
    /// (ADR 0247).
    #[test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    fn while_a_table_is_locked_a_request_that_gets_no_connection_hears_that_the_server_is_busy() {
        let admin_url = admin_url();
        let shared = Database::create("busy_table_shared", &admin_url);
        let mut orders = Database::create("busy_table_orders", &admin_url);
        let more = if orders.url.contains('?') { '&' } else { '?' };
        orders.url += &format!("{more}options=-c%20lock_timeout%3D0");
        run(async {
            let app = TestApp::start(&shared, &orders).await;
            let token = app.sign_up().await;
            let order = Some(json!({ "totalCents": 700 }));
            let over_rest = |method, body| app.call(method, "/api/v1/orders", &token, body);
            let over_graphql = |body| app.call(Method::POST, "/graphql", &token, Some(body));
            let placed = over_rest(Method::POST, order.clone()).await;
            assert_eq!(placed.status, StatusCode::CREATED, "{placed:?}");
            let mut someone = PgConnection::connect(&orders.url).await.expect("connect");
            let mut lock = someone.begin().await.expect("begin");
            sqlx::query("LOCK TABLE orders.orders")
                .execute(&mut *lock)
                .await
                .expect("the table is locked");
            let logged = TracedErrors::start();

            let first = async {
                let list = || over_rest(Method::GET, None);
                let (one, two) = tokio::join!(list(), list());
                [one, two]
            };
            let others = async {
                let pool = app.pool("orders");
                while pool.size() < 2 || pool.num_idle() > 0 {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                let batch = [LIST, PLACE, "{ __typename }"].map(|query| json!({ "query": query }));
                let answers = tokio::join!(
                    over_rest(Method::GET, None),
                    over_rest(Method::POST, order),
                    over_graphql(json!({ "query": LIST })),
                    over_graphql(json!({ "query": PLACE })),
                    over_graphql(json!(batch)),
                );
                lock.rollback().await.expect("rollback");
                answers
            };
            let (first, (list, place, query, mutation, batch)) = tokio::join!(first, others);

            let busy = StatusCode::SERVICE_UNAVAILABLE;
            list.is(busy, "request.server_busy", Some("5"));
            // It may have written something, as far as anybody can tell.
            place.is(busy, "request.server_busy", None);
            let wait = json!({
                "code": "SERVICE_UNAVAILABLE",
                "reason": "request.server_busy",
                "retryAfter": 5,
            });
            let check_first = json!({
                "code": "SERVICE_UNAVAILABLE",
                "reason": "request.server_busy",
            });
            for (answer, extended) in [
                (&query.body, &wait),
                (&mutation.body, &check_first),
                (&batch.body[0], &wait),
                (&batch.body[1], &check_first),
            ] {
                assert_eq!(extensions(answer), *extended, "{answer}");
            }
            assert_eq!(batch.body[2]["data"]["__typename"], "Query", "{batch:?}");
            assert_eq!(logged.events(), [], "nothing is broken");

            // And it is over as soon as the table is free: the orders of the
            // others are not there.
            let last = over_rest(Method::GET, None).await;
            for list in first.into_iter().chain([last]) {
                assert_eq!(list.status, StatusCode::OK, "{list:?}");
                assert_eq!(list.body["items"].as_array().map(Vec::len), Some(1));
            }
        });
    }

    #[test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    fn a_request_whose_caller_is_not_found_in_time_may_be_sent_again_whatever_it_is() {
        let admin_url = admin_url();
        let shared = Database::create("busy_caller_shared", &admin_url);
        let orders = Database::create("busy_caller_orders", &admin_url);
        run(async {
            let app = TestApp::start(&shared, &orders).await;
            let token = app.sign_up().await;
            let logged = TracedErrors::start();
            let _held = app.hold_all("identity").await;

            let (list, place, over_graphql, service_token) = tokio::join!(
                app.call(Method::GET, "/api/v1/orders", &token, None),
                app.call(
                    Method::POST,
                    "/api/v1/orders",
                    &token,
                    Some(json!({ "totalCents": 700 }))
                ),
                app.call(
                    Method::POST,
                    "/graphql",
                    &token,
                    Some(json!({ "query": PLACE }))
                ),
                app.ask_for_a_token(),
            );

            // None of them began, so none has written anything.
            let busy = StatusCode::SERVICE_UNAVAILABLE;
            for answer in [list, place, over_graphql] {
                answer.is(busy, "request.server_busy", Some("5"));
            }
            // This one may have, and says so in OAuth's words.
            service_token.is(busy, "temporarily_unavailable", None);
            assert_eq!(logged.events(), [], "nothing is broken");
        });
    }

    #[test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    fn what_postgres_refuses_is_an_internal_error_as_before() {
        let admin_url = admin_url();
        let shared = Database::create("busy_broken_shared", &admin_url);
        let orders = Database::create("busy_broken_orders", &admin_url);
        run(async {
            let app = TestApp::start(&shared, &orders).await;
            let token = app.sign_up().await;
            sqlx::query("ALTER TABLE orders.orders RENAME TO gone")
                .execute(&app.pool("orders"))
                .await
                .expect("the table is renamed");
            let logged = TracedErrors::start();

            let list = app.call(Method::GET, "/api/v1/orders", &token, None).await;
            let query = Some(json!({ "query": LIST }));
            let over_graphql = app.call(Method::POST, "/graphql", &token, query).await;

            list.is(StatusCode::INTERNAL_SERVER_ERROR, "internal", None);
            assert_eq!(
                extensions(&over_graphql.body),
                json!({ "code": "INTERNAL_SERVER_ERROR", "reason": "internal" })
            );
            let logged = logged.events();
            assert_eq!(logged.len(), 2, "one for each: {logged:?}");
            for event in logged {
                assert_eq!(event.message, "internal error");
                let causes = &event.errors["error"];
                assert!(causes[0].contains("does not exist"), "{causes:?}");
            }
        });
    }
}
