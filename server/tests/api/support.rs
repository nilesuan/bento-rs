//! The program that the tests drive: [`testing::TestApp`], made from this
//! one, with each setting that a test of the framework's needs, and with
//! what the example keeps, for a test to fill and look into.

use std::{ops::Deref, sync::Arc, time::Duration};

use axum::http::HeaderValue;
use framework::{Authentication, RequestCounters, RequestLimits, RouteLimit, Settings};
use identity_application::{AppSettings, AppSignInSettings, AttemptLimits, ProviderSettings};
use identity_domain::{
    AllowedApps, AppDocumentFields, AttemptKeys, RequiredClaim, Resources, RevokedTokens,
};
use identity_infrastructure::{InMemoryAppDocuments, OidcSettings, testing::FakeProvider};
use kernel::UserEraser;
use orders_application::EraseCustomerOrders;
use orders_domain::{CustomerId, Order, OrderId, OrderRepository, OrderStatus};
use orders_infrastructure::InMemoryOrderRepository;
use platform::{config::RequestLimitsConfig, database::ReadYourWrites, hosts::AllowedHost};
use server::Orders;
use testing::Options;
use uuid::Uuid;

pub use testing::{
    CLIENT_IP_HEADER, MAX_DOWNLOADS, MAX_UPLOAD_BYTES, MAX_UPLOADS, PASSWORD, RawResponse,
    TestResponse, TestUser, bearer, names,
};

/// An app that [`TestApp::with_apps`] lets in: the address of its document,
/// and where it has people sent back to.
pub const APP: &str = "https://claude.ai/oauth/client";
pub const APP_RETURN: &str = "https://claude.ai/callback";

/// The part of the API that the app asks for.
pub const APP_RESOURCE: &str = "https://api.example.com/mcp";

/// The secret that the app keeps, and the challenge made from it: the
/// example of RFC 7636, appendix B.
pub const APP_VERIFIER: &str = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
pub const APP_CHALLENGE: &str = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM";

/// The settings of [`TestApp::with_apps`]: this server is at
/// `https://api.example.com`, and lets in the apps on [`APP`]'s host, for
/// [`APP_RESOURCE`].
pub fn app_settings() -> AppSettings {
    AppSettings {
        resources: Resources::new(vec![APP_RESOURCE.to_owned()]),
        sign_in: Some(AppSignInSettings {
            issuer: "https://api.example.com".to_owned(),
            allowed: AllowedApps::parse(&["claude.ai"]).expect("a host"),
        }),
    }
}

/// The test settings, with `secret` as `AUTH_JWT_SECRET` and `previous` as
/// `AUTH_JWT_PREVIOUS_SECRETS`. The limits on attempts keep the keys of the
/// test settings, as with `AUTH_ATTEMPTS_KEY` set.
pub fn jwt_settings(secret: &str, previous: &[&str]) -> Settings {
    let mut settings = Settings::for_tests();
    let Authentication::Builtin {
        jwt_secret,
        jwt_previous_secrets,
        ..
    } = &mut settings.authentication
    else {
        panic!("the test settings keep the accounts");
    };
    secret.clone_into(jwt_secret);
    *jwt_previous_secrets = previous.iter().map(|&secret| secret.to_owned()).collect();
    settings
}

/// How the app reads `provider`'s tokens where it lets in only those whose
/// `claim` has `value`, as `AUTH_OIDC_REQUIRED_CLAIM=<claim>=<value>` does.
pub fn requiring(provider: &FakeProvider, claim: &str, value: &str) -> OidcSettings {
    OidcSettings {
        required_claim: Some(RequiredClaim {
            claim: claim.to_owned(),
            value: value.to_owned(),
        }),
        ..provider.settings()
    }
}

/// `origins`, as `APP_CORS_ALLOWED_ORIGINS` gives them.
fn header_values(origins: &[&str]) -> Vec<HeaderValue> {
    origins
        .iter()
        .map(|origin| HeaderValue::from_str(origin).expect("an origin"))
        .collect()
}

/// The limits on requests that `limits` sets, the routes' own that the
/// program sets, and `routes`, counted by `counters`.
fn request_limits(
    settings: &Settings,
    limits: &RequestLimitsConfig,
    routes: Vec<RouteLimit>,
    counters: RequestCounters,
) -> RequestLimits {
    let keys = settings
        .attempt_keys()
        .expect("the test settings keep the accounts")
        .clone();
    RequestLimits::new(limits, keys, counters)
        .and_then(|limits| limits.with_routes(server::program().route_limits().iter().cloned()))
        .and_then(|limits| limits.with_routes(routes))
        .expect("valid limits")
}

/// The program, driven in-process. It does all that [`testing::TestApp`]
/// does, which it derefs to.
pub struct TestApp {
    app: testing::TestApp,
    orders: Arc<InMemoryOrderRepository>,
    app_documents: InMemoryAppDocuments,
}

impl Deref for TestApp {
    type Target = testing::TestApp;

    fn deref(&self) -> &testing::TestApp {
        &self.app
    }
}

impl TestApp {
    pub async fn in_memory() -> Self {
        Self::start(Options::default()).await
    }

    /// The app, whose settings let `listed` alone be admins.
    pub async fn with_admins(listed: impl IntoIterator<Item = Uuid>) -> Self {
        let settings = Settings {
            admins: Some(listed.into_iter().collect()),
            ..Settings::for_tests()
        };
        Self::with_settings(settings).await
    }

    /// The app, with `provider` keeping the accounts.
    pub async fn with_provider(provider: &FakeProvider) -> Self {
        Self::with_settings(Settings::for_tests().with_provider(provider.settings())).await
    }

    /// The app, with `provider` keeping the accounts, and its tokens
    /// trusted as `sign_in` says.
    pub async fn with_provider_trusted(provider: &FakeProvider, sign_in: ProviderSettings) -> Self {
        Self::with_settings(
            Settings::for_tests().with_provider_trusted(provider.settings(), sign_in),
        )
        .await
    }

    /// The app, with `provider` keeping the accounts, and only those whose
    /// token has `claim` with `value` coming in: see [`requiring`].
    pub async fn with_provider_requiring(
        provider: &FakeProvider,
        claim: &str,
        value: &str,
    ) -> Self {
        let provider = requiring(provider, claim, value);
        Self::with_settings(Settings::for_tests().with_provider(provider)).await
    }

    /// The app, signing access tokens with `secret`, and reading those that
    /// `secret` or one of `previous` signed: see [`jwt_settings`].
    pub async fn with_jwt_secrets(secret: &str, previous: &[&str]) -> Self {
        Self::with_settings(jwt_settings(secret, previous)).await
    }

    /// The app, with the default limits on attempts changed by `limits`.
    pub async fn with_attempt_limits(limits: impl FnOnce(&mut AttemptLimits)) -> Self {
        Self::with_settings(Settings::for_tests().with_attempt_limits(limits)).await
    }

    /// The app, letting people connect [`APP`] to their accounts: the
    /// settings name its host (`AUTH_CONNECTED_APPS`, see
    /// [`app_settings`]), and `identity:ConnectedApps` is on for everyone.
    /// Every other test app lets no app in, as a deployment that does
    /// neither.
    pub async fn with_apps() -> Self {
        Self::with_apps_and_attempt_limits(|_| {}).await
    }

    /// The same, with the default limits on attempts changed by `limits`.
    pub async fn with_apps_and_attempt_limits(limits: impl FnOnce(&mut AttemptLimits)) -> Self {
        let app = Self::whose_settings_name_an_app(limits).await;
        app.turn_on("identity:ConnectedApps").await;
        app
    }

    /// As [`with_apps`](Self::with_apps), before an admin has turned
    /// `identity:ConnectedApps` on.
    pub async fn with_apps_off() -> Self {
        Self::whose_settings_name_an_app(|_| {}).await
    }

    async fn whose_settings_name_an_app(limits: impl FnOnce(&mut AttemptLimits)) -> Self {
        let settings = Settings::for_tests()
            .with_apps(app_settings())
            .with_attempt_limits(limits);
        let app = Self::with_settings(settings).await;
        app.publish_app(APP, &[APP_RETURN]);
        app
    }

    /// Has the document at `address` say that it is of an app called
    /// "Claude", which has people sent back to `returns`.
    pub fn publish_app(&self, address: &str, returns: &[&str]) {
        let document = AppDocumentFields {
            client_id: address.to_owned(),
            client_name: Some("Claude".to_owned()),
            redirect_uris: returns.iter().map(|&uri| uri.to_owned()).collect(),
            ..AppDocumentFields::default()
        };
        self.app_documents.publish(address, document);
    }

    /// The app, letting web apps on `origins` call it from a browser.
    pub async fn with_cors(origins: &[&str]) -> Self {
        Self::with_request_timeout_and_cors(Duration::from_secs(30), origins).await
    }

    /// The app, answering for `hosts` alone (`APP_ALLOWED_HOSTS`): each
    /// request has to name one of them. Every other test app answers for
    /// any.
    pub async fn with_allowed_hosts(hosts: &[&str]) -> Self {
        Self::with_allowed_hosts_and_cors(hosts, &[]).await
    }

    /// The same, letting web apps on `origins` call it from a browser.
    pub async fn with_allowed_hosts_and_cors(hosts: &[&str], origins: &[&str]) -> Self {
        Self::start(Options {
            allowed_hosts: hosts
                .iter()
                .map(|host| AllowedHost::parse(host).expect("a host"))
                .collect(),
            cors_allowed_origins: header_values(origins),
            ..Options::default()
        })
        .await
    }

    /// The app, serving GraphiQL (`APP_GRAPHIQL`) and answering
    /// introspection (`APP_GRAPHQL_INTROSPECTION`) as told. Every other
    /// test app has both off, as a deployment that sets neither.
    pub async fn with_graphql(graphiql: bool, introspection: bool) -> Self {
        Self::start(Options {
            graphiql,
            introspection,
            ..Options::default()
        })
        .await
    }

    /// The app, with GraphQL off (`APP_GRAPHQL`), and GraphiQL and
    /// introspection on, which `serve` refuses to start with.
    pub async fn without_graphql() -> Self {
        Self::start(Options {
            graphql: false,
            graphiql: true,
            introspection: true,
            ..Options::default()
        })
        .await
    }

    /// The app, with the limits on requests that `limits` sets
    /// (`APP_RATE_LIMIT_*`), counted in memory, besides the routes' own
    /// that the program sets, and `routes`.
    pub async fn with_request_limits(limits: RequestLimitsConfig, routes: Vec<RouteLimit>) -> Self {
        Self::with_request_limits_counted_by(limits, routes, RequestCounters::in_memory()).await
    }

    /// The app, with `provider` keeping the accounts, and the limits on
    /// requests that `limits` sets, counted as `serve` counts them there:
    /// in memory, under keys of this app's own.
    pub async fn with_provider_and_request_limits(
        provider: OidcSettings,
        limits: RequestLimitsConfig,
    ) -> Self {
        let request_limits =
            RequestLimits::new(&limits, AttemptKeys::random(), RequestCounters::in_memory())
                .expect("valid limits");
        Self::start(Options {
            settings: Settings::for_tests().with_provider(provider),
            request_limits,
            ..Options::default()
        })
        .await
    }

    /// The same as [`Self::with_request_limits`], counted by `counters`,
    /// which another app may share, as instances share a cache server.
    pub async fn with_request_limits_counted_by(
        limits: RequestLimitsConfig,
        routes: Vec<RouteLimit>,
        counters: RequestCounters,
    ) -> Self {
        let settings = Settings::for_tests();
        Self::start(Options {
            request_limits: request_limits(&settings, &limits, routes, counters),
            settings,
            ..Options::default()
        })
        .await
    }

    /// The app, serving the REST API's OpenAPI document (`APP_OPENAPI`).
    /// Every other test app has it off, as a deployment that does not set
    /// it.
    pub async fn with_openapi() -> Self {
        Self::start(Options {
            openapi: true,
            ..Options::default()
        })
        .await
    }

    /// The app, keeping callers' windows of read-your-writes in `windows`,
    /// as it does when a module reads a replica. Its in-memory stores have
    /// no replica, so a window changes no answer: ask `windows` which are
    /// open.
    pub async fn with_read_your_writes(windows: ReadYourWrites) -> Self {
        Self::start(Options {
            read_your_writes: Some(windows),
            ..Options::default()
        })
        .await
    }

    /// The same, with the limits on requests that `limits` sets too,
    /// counted in memory.
    pub async fn with_read_your_writes_and_request_limits(
        windows: ReadYourWrites,
        limits: RequestLimitsConfig,
    ) -> Self {
        let settings = Settings::for_tests();
        let counters = RequestCounters::in_memory();
        Self::start(Options {
            read_your_writes: Some(windows),
            request_limits: request_limits(&settings, &limits, Vec::new(), counters),
            settings,
            ..Options::default()
        })
        .await
    }

    /// The app, with explicit timeout and CORS settings.
    pub async fn with_request_timeout_and_cors(
        request_timeout: Duration,
        origins: &[&str],
    ) -> Self {
        Self::start(Options {
            settings: Settings {
                request_timeout,
                ..Settings::for_tests()
            },
            cors_allowed_origins: header_values(origins),
            ..Options::default()
        })
        .await
    }

    /// The app, with `revoked` as its list of revoked access tokens, which
    /// a test may make fail.
    pub async fn with_revoked_tokens(revoked: Arc<dyn RevokedTokens>) -> Self {
        Self::start(Options {
            revoked_tokens: revoked,
            ..Options::default()
        })
        .await
    }

    /// As [`TestApp::with_revoked_tokens`], whose requests time out after
    /// `request_timeout`.
    pub async fn with_revoked_tokens_and_request_timeout(
        revoked: Arc<dyn RevokedTokens>,
        request_timeout: Duration,
    ) -> Self {
        Self::start(Options {
            settings: Settings {
                request_timeout,
                ..Settings::for_tests()
            },
            revoked_tokens: revoked,
            ..Options::default()
        })
        .await
    }

    async fn with_settings(settings: Settings) -> Self {
        Self::start(Options {
            settings,
            ..Options::default()
        })
        .await
    }

    async fn start(options: Options) -> Self {
        let app_documents = InMemoryAppDocuments::default();
        let orders = Arc::new(InMemoryOrderRepository::default());
        let program = server::program_with(Orders {
            in_memory: orders.clone(),
        });
        let options = Options {
            app_documents: Arc::new(app_documents.clone()),
            ..options
        };
        Self {
            app: testing::TestApp::with(&program, options).await,
            orders,
            app_documents,
        }
    }

    /// Stores an order, as a request does once it is past every check. The
    /// total may be over what they allow, as one stored before they did.
    pub async fn seed_order(&self, customer: &TestUser, total_cents: i64) -> Uuid {
        let id = OrderId::generate();
        let order = Order::restore(
            id,
            CustomerId::from_uuid(customer.uuid()),
            total_cents,
            OrderStatus::Placed,
            self.now(),
            None,
        );
        self.orders.insert(&order).await.expect("stored");
        id.as_uuid()
    }

    /// What erases a deleted user's orders in this app.
    pub fn orders_eraser(&self) -> Arc<dyn UserEraser> {
        Arc::new(EraseCustomerOrders::new(self.orders.clone()))
    }
}
