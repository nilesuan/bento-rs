//! A caller reads their own writes while a replica lags (ADR 0087). The
//! replica is a second database on the same server, with the same schema,
//! that never receives a write: whatever reads it misses every order. With
//! a replica, the caller who placed an order lists it at once, while another
//! caller's list of the same orders still reads the replica; with the
//! window at 0, the caller misses it too, as every caller did before; and
//! without a replica, every list reads the writer, as before, and no window
//! is kept. Ignored by default, like the contracts' Postgres runs.

// These are tests: a panic in one, or in a helper of one, fails that
// test, as it should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

#[path = "support/database.rs"]
mod database;

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use std::{
        num::{NonZeroU32, NonZeroUsize},
        sync::Arc,
        time::Duration,
    };

    use access_application::Principal;
    use axum::{
        Router,
        body::Body,
        http::{Method, Request, StatusCode, header},
    };
    use files_infrastructure::InMemoryBlobStore;
    use framework::{App, ClientIp, Health, Modules, RequestLimits, Settings, files::FileLimits};
    use http_body_util::BodyExt as _;
    use jobs_infrastructure::InMemoryJobQueue;
    use kernel::{Actor, Clock as _, SystemClock};
    use notifications_infrastructure::InMemoryMailbox;
    use platform::{
        config::Config,
        database::{self, ReadYourWrites},
        resources::{Opening, Resources},
    };
    use serde_json::{Value, json};
    use tower::ServiceExt as _;
    use uuid::Uuid;

    use super::database::Database;

    const PASSWORD: &str = "correct horse battery staple";

    /// The app, on `writer`, reading lists from `replica` if given, with
    /// `DATABASE_READ_YOUR_WRITES_SECS` set to `window` if given. Both
    /// databases are migrated: a replica holds the writer's schema.
    struct TestApp {
        router: Router,
        modules: Modules,
        /// Where the app keeps callers' windows, if anywhere.
        windows: Option<ReadYourWrites>,
    }

    /// A signed-in caller.
    struct Caller {
        id: Uuid,
        token: String,
    }

    impl TestApp {
        async fn start(
            writer: &Database,
            replica: Option<&Database>,
            window: Option<&str>,
        ) -> Self {
            let variables = [
                ("DATABASE_URL", Some(writer.url.as_str())),
                (
                    "DATABASE_READ_URL",
                    replica.map(|replica| replica.url.as_str()),
                ),
                ("DATABASE_READ_YOUR_WRITES_SECS", window),
                ("DATABASE_MAX_CONNECTIONS", Some("4")),
            ];
            let program = server::program();
            let config = Config::from_lookup("tests", &program.module_names(), |name| {
                variables
                    .iter()
                    .find(|(variable, _)| *variable == name)
                    .and_then(|(_, value)| value.map(str::to_owned))
            })
            .expect("a valid configuration");
            if let Some(replica) = replica {
                let pool = database::pool(&replica.url, NonZeroU32::MIN, 0).expect("a pool");
                let migrations = program.migrations().into_iter();
                let migrators: Vec<_> = migrations.map(|(_, migrator)| migrator).collect();
                database::migrate(&pool, &migrators)
                    .await
                    .expect("the replica's schema");
                pool.close().await;
            }
            // It runs the migrations next.
            let migrates = true;
            let resources = Resources::connect(&config, migrates, Opening::OnFirstUse)
                .await
                .expect("the databases");
            for (module, migrator) in program.migrations() {
                let module = resources.module(module).expect("a module");
                database::migrate(module.database.writer(), &[migrator])
                    .await
                    .expect("the writer's schema");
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
            // The list of revoked tokens, kept in this process, refuses
            // every token issued in the second it began, or before: sign
            // in from the next one, as a client of a new instance would.
            let started = SystemClock.now().timestamp();
            while SystemClock.now().timestamp() <= started {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let router = App {
                modules: modules.clone(),
                health: Health::default(),
                request_timeout: Duration::from_secs(30),
                client_ip: ClientIp::Peer,
                files: Some(FileLimits {
                    max_bytes: 1024 * 1024,
                    max_uploads: NonZeroUsize::MIN,
                    max_downloads: NonZeroUsize::MIN,
                }),
                cors_allowed_origins: Vec::new(),
                allowed_hosts: Vec::new(),
                graphql: true,
                graphiql: false,
                introspection: false,
                openapi: false,
                request_limits: RequestLimits::off(),
                read_your_writes: resources.read_your_writes(),
            }
            .router();
            Self {
                router,
                modules,
                windows: resources.read_your_writes(),
            }
        }

        async fn send(
            &self,
            method: Method,
            uri: &str,
            caller: Option<&Caller>,
            body: Option<Value>,
        ) -> (StatusCode, Value) {
            let mut request = Request::builder().method(method).uri(uri);
            if let Some(caller) = caller {
                request = request.header(header::AUTHORIZATION, format!("Bearer {}", caller.token));
            }
            let request = match body {
                Some(body) => request
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string())),
                None => request.body(Body::empty()),
            }
            .expect("a request");
            let response = self
                .router
                .clone()
                .oneshot(request)
                .await
                .expect("a response");
            let status = response.status();
            let bytes = response
                .into_body()
                .collect()
                .await
                .expect("a body")
                .to_bytes();
            let body = if bytes.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&bytes).expect("a JSON body")
            };
            (status, body)
        }

        async fn sign_up(&self, email: &str) -> Caller {
            let body = json!({ "email": email, "name": "Ada Lovelace", "password": PASSWORD });
            let (status, session) = self
                .send(Method::POST, "/api/v1/auth/sign-up", None, Some(body))
                .await;
            assert_eq!(status, StatusCode::CREATED, "{session}");
            Caller {
                id: session["userId"]
                    .as_str()
                    .expect("a user id")
                    .parse()
                    .expect("a UUID"),
                token: session["accessToken"].as_str().expect("a token").to_owned(),
            }
        }

        /// A user with the `admin` role, given as `bento grant-role` does,
        /// outside any request.
        async fn admin(&self, email: &str) -> Caller {
            let admin = self.sign_up(email).await;
            self.modules
                .access
                .assign_role
                .execute(&Actor::system(), Principal::User(admin.id), "admin")
                .await
                .expect("granting the role");
            admin
        }

        /// Places an order as `customer`, and returns its id.
        async fn place_order(&self, customer: &Caller) -> String {
            let body = json!({ "totalCents": 1500 });
            let (status, order) = self
                .send(Method::POST, "/api/v1/orders", Some(customer), Some(body))
                .await;
            assert_eq!(status, StatusCode::CREATED, "{order}");
            order["id"].as_str().expect("an id").to_owned()
        }

        /// Runs `query` over GraphQL as `caller`, and returns its data.
        async fn graphql(&self, caller: &Caller, query: &str) -> Value {
            let body = json!({ "query": query });
            let (status, response) = self
                .send(Method::POST, "/graphql", Some(caller), Some(body))
                .await;
            assert_eq!(status, StatusCode::OK, "{response}");
            assert!(response["errors"].is_null(), "{response}");
            response["data"].clone()
        }

        /// The ids of the orders of `customer` that `caller` lists in the
        /// batch in which they place an order of their own. The operations
        /// of a batch run at once, so whether the list holds that one too is
        /// up to chance: `customer` is someone else.
        async fn listed_beside_a_mutation(
            &self,
            caller: &Caller,
            customer: &Caller,
        ) -> Vec<String> {
            assert_ne!(caller.id, customer.id);
            let batch = json!([
                { "query": "mutation { placeOrder(input: { totalCents: 700 }) { id } }" },
                {
                    "query": "query($customer: UUID) { orders(customerId: $customer) { nodes { id } } }",
                    "variables": { "customer": customer.id },
                },
            ]);
            let (status, answers) = self
                .send(Method::POST, "/graphql", Some(caller), Some(batch))
                .await;
            assert_eq!(status, StatusCode::OK, "{answers}");
            assert!(
                answers[0]["errors"].is_null() && answers[1]["errors"].is_null(),
                "{answers}"
            );
            ids(&answers[1]["data"]["orders"]["nodes"])
        }

        /// The ids of the orders of `customer` that `caller` lists.
        async fn listed(&self, caller: &Caller, customer: &Caller) -> Vec<String> {
            let uri = format!("/api/v1/orders?customerId={}", customer.id);
            let (status, page) = self.send(Method::GET, &uri, Some(caller), None).await;
            assert_eq!(status, StatusCode::OK, "{page}");
            ids(&page["items"])
        }
    }

    /// The ids of `orders`, a page of them.
    fn ids(orders: &Value) -> Vec<String> {
        orders
            .as_array()
            .expect("a page")
            .iter()
            .map(|order| order["id"].as_str().expect("an id").to_owned())
            .collect()
    }

    fn run(test: impl std::future::Future<Output = ()>) {
        tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("a runtime")
            .block_on(test);
    }

    fn admin_url() -> String {
        std::env::var("DATABASE_URL").expect("DATABASE_URL is set")
    }

    #[test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    fn a_caller_lists_their_own_write_at_once_while_the_replica_lags() {
        let admin_url = admin_url();
        let writer = Database::create("ryw_lagging_writer", &admin_url);
        let replica = Database::create("ryw_lagging_replica", &admin_url);
        run(async {
            let app = TestApp::start(&writer, Some(&replica), None).await;
            let ada = app.sign_up("ada@example.com").await;
            let grace = app.admin("grace@example.com").await;

            let order = app.place_order(&ada).await;

            assert_eq!(
                app.listed(&ada, &ada).await,
                [order],
                "the customer who placed it lists it at once"
            );
            assert_eq!(
                app.listed(&grace, &ada).await,
                Vec::<String>::new(),
                "another caller's list still reads the replica, which lacks it"
            );
            // Over GraphQL, for a caller whose one write is a mutation.
            let lin = app.sign_up("lin@example.com").await;
            let placed = app
                .graphql(
                    &lin,
                    "mutation { placeOrder(input: { totalCents: 1500 }) { id } }",
                )
                .await;
            let listed = app.graphql(&lin, "{ orders { nodes { id } } }").await;
            assert_eq!(
                listed["orders"]["nodes"],
                json!([{ "id": placed["placeOrder"]["id"] }]),
                "the caller who placed it over GraphQL lists it at once"
            );

            let windows = app.windows.as_ref().expect("windows, with a replica");
            assert_eq!(windows.window(), Duration::from_secs(5), "by default");
            assert!(windows.must_read_writer(ada.id).await);
            assert!(!windows.must_read_writer(grace.id).await);
        });
    }

    #[test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    fn the_operations_batched_with_a_mutation_read_from_the_writer() {
        let admin_url = admin_url();
        let writer = Database::create("ryw_batch_writer", &admin_url);
        let replica = Database::create("ryw_batch_replica", &admin_url);
        run(async {
            let app = TestApp::start(&writer, Some(&replica), None).await;
            let ada = app.sign_up("ada@example.com").await;
            let grace = app.admin("grace@example.com").await;
            let order = app.place_order(&ada).await;
            assert_eq!(
                app.listed(&grace, &ada).await,
                Vec::<String>::new(),
                "Grace has written nothing, so her lists read the replica"
            );

            assert_eq!(
                app.listed_beside_a_mutation(&grace, &ada).await,
                [order],
                "an operation batched with a mutation reads the writer"
            );
        });
    }

    #[test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    fn with_the_window_at_zero_a_caller_misses_their_own_write_on_the_replica() {
        let admin_url = admin_url();
        let writer = Database::create("ryw_off_writer", &admin_url);
        let replica = Database::create("ryw_off_replica", &admin_url);
        run(async {
            let app = TestApp::start(&writer, Some(&replica), Some("0")).await;
            let ada = app.sign_up("ada@example.com").await;
            let grace = app.admin("grace@example.com").await;

            app.place_order(&ada).await;

            assert_eq!(app.listed(&ada, &ada).await, Vec::<String>::new());
            assert_eq!(
                app.listed_beside_a_mutation(&grace, &ada).await,
                Vec::<String>::new(),
                "nor does an operation batched with a mutation read the writer"
            );
            assert!(app.windows.is_none(), "no window is kept or asked about");
        });
    }

    #[test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    fn without_a_replica_every_caller_lists_from_the_writer_as_before() {
        let admin_url = admin_url();
        let writer = Database::create("ryw_alone_writer", &admin_url);
        run(async {
            let app = TestApp::start(&writer, None, None).await;
            let ada = app.sign_up("ada@example.com").await;
            let grace = app.admin("grace@example.com").await;

            let order = app.place_order(&ada).await;

            assert_eq!(app.listed(&ada, &ada).await, std::slice::from_ref(&order));
            assert_eq!(app.listed(&grace, &ada).await, [order]);
            assert!(
                app.windows.is_none(),
                "every read is the writer's, so no window is kept or asked about"
            );
        });
    }
}
