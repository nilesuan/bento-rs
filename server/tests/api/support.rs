use std::{
    num::{NonZeroU32, NonZeroUsize},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
    time::{Duration, Instant},
};

use access_application::Principal;
use axum::{
    Router,
    body::{Body, Bytes},
    http::{HeaderMap, HeaderName, HeaderValue, Method, Request, StatusCode, header},
    response::Response,
};
use files_domain::{BlobKey, BlobStore, Content, Pieces, StoredBlob, jobs::SWEEP_UNUSED_CONTENT};
use files_infrastructure::InMemoryBlobStore;
use framework::{
    App, Authentication, ClientIp, Health, InMemory, Modules, RequestCounters, RequestLimits,
    RouteLimit, SetRollout, Settings, Sweeper, Swept, Worker, files::FileLimits,
};
use http_body_util::BodyExt;
use identity_application::{AppSettings, AppSignInSettings, AttemptLimits, ProviderSettings};
use identity_domain::{AllowedApps, AppDocumentFields, AttemptKeys, Resources, RevokedTokens};
use identity_infrastructure::{InMemoryAppDocuments, InMemoryRevokedTokens, testing::FakeProvider};
use kernel::{Actor, AppError, Clock, NewJob, SystemClock, TimeDelta, Timestamp, UserEraser};
use notifications_domain::{DeliveryError, Email, EmailSender, jobs::SEND_EMAIL};
use notifications_infrastructure::InMemoryMailbox;
use orders_application::EraseCustomerOrders;
use orders_domain::{CustomerId, Order, OrderId, OrderRepository, OrderStatus};
use orders_infrastructure::InMemoryOrderRepository;
use platform::{config::RequestLimitsConfig, database::ReadYourWrites};
use serde_json::{Value, json};
use server::Orders;
use tokio::sync::watch;
use tower::ServiceExt;
use uuid::Uuid;

/// The password every test user signs up with.
pub const PASSWORD: &str = "correct horse battery staple";

/// Where the test app reads the caller's address, as it would behind a
/// proxy: requests sent in-process have no TCP peer.
pub const CLIENT_IP_HEADER: &str = "x-forwarded-for";

/// The largest upload the test app accepts, kept small so that a test can
/// go over it cheaply, but over the limit for other bodies, 64 KiB, which
/// must not apply to uploads.
pub const MAX_UPLOAD_BYTES: usize = 128 * 1024;

/// How many uploads the test app carries at once, and one caller a quarter of
/// them.
pub const MAX_UPLOADS: NonZeroUsize = NonZeroUsize::new(8).expect("it is not 0");

/// How many downloads, in the same way: another number, so that a test fails
/// where one takes the other's place.
pub const MAX_DOWNLOADS: NonZeroUsize = NonZeroUsize::new(4).expect("it is not 0");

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

/// The settings of the router that `Settings` does not hold. By default,
/// those of a deployment that turns GraphQL on and sets none of the others:
/// no CORS, no GraphiQL, no introspection, no OpenAPI document and no limit
/// on requests; and of one without a replica, which keeps no window of
/// read-your-writes.
#[derive(Default)]
struct Http {
    without_graphql: bool,
    cors_allowed_origins: Vec<HeaderValue>,
    graphiql: bool,
    introspection: bool,
    read_your_writes: Option<ReadYourWrites>,
    openapi: bool,
    request_limits: Option<RequestLimits>,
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

/// The app, driven in-process through `tower::ServiceExt::oneshot`.
pub struct TestApp {
    router: Router,
    modules: Modules,
    /// What the probes answer, as the process keeps it.
    health: Health,
    mail_server: Arc<MailServer>,
    orders: Arc<InMemoryOrderRepository>,
    /// Every email delivered so far, oldest first.
    sent: Mutex<Vec<Email>>,
    clock: Arc<TestClock>,
    blobs: CountedBlobs,
    app_documents: InMemoryAppDocuments,
}

/// Where the app's emails go: a mailbox, but while a test has the mail
/// server refuse them ([`TestApp::refuse_emails`]).
#[derive(Default)]
struct MailServer {
    mailbox: InMemoryMailbox,
    refusal: Mutex<Option<Refusal>>,
}

/// Makes a [`DeliveryError`] of a mail server's reply:
/// `DeliveryError::temporary`, `DeliveryError::permanent`, or a function
/// that makes a `DeliveryError::sender_refused`.
type Refusal = fn(String) -> DeliveryError;

#[async_trait::async_trait]
impl EmailSender for MailServer {
    async fn send(&self, email: &Email, deadline: Instant) -> Result<(), DeliveryError> {
        let refusal = *self.refusal.lock().unwrap_or_else(PoisonError::into_inner);
        match refusal {
            // As a mail server's reply does, it repeats the address.
            Some(refusal) => Err(refusal(format!("no mail for {} now", email.to().as_str()))),
            None => self.mailbox.send(email, deadline).await,
        }
    }
}

/// Where the app's files go: memory, which takes each content at the app's
/// time, and it counts what is read of them ([`TestApp::file_bytes_read`]).
#[derive(Clone)]
struct CountedBlobs {
    memory: InMemoryBlobStore,
    read: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl BlobStore for CountedBlobs {
    async fn put(&self, key: &BlobKey, content: Content) -> Result<(), AppError> {
        self.memory.put(key, content).await
    }

    async fn get(&self, key: &BlobKey) -> Result<Option<Content>, AppError> {
        let content = self.memory.get(key).await?;
        let read = self.read.clone();
        Ok(content.map(|content| Content::new(content.size(), Counted { content, read })))
    }

    async fn delete(&self, key: &BlobKey) -> Result<(), AppError> {
        self.memory.delete(key).await
    }

    async fn list(&self, after: Option<&BlobKey>, limit: u32) -> Result<Vec<StoredBlob>, AppError> {
        self.memory.list(after, limit).await
    }
}

struct Counted {
    content: Content,
    read: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl Pieces for Counted {
    async fn next(&mut self) -> Result<Option<Bytes>, AppError> {
        let piece = self.content.next().await?;
        self.read
            .fetch_add(piece.as_ref().map_or(0, Bytes::len), SeqCst);
        Ok(piece)
    }
}

/// The app's clock: the real time, moved forward as far as a test asks
/// ([`TestApp::advance`]).
#[derive(Debug, Default)]
struct TestClock(Mutex<TimeDelta>);

impl Clock for TestClock {
    fn now(&self) -> Timestamp {
        SystemClock.now() + *self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// A response with its body parsed as JSON (`Value::Null` when empty).
#[derive(Debug)]
pub struct TestResponse {
    pub status: StatusCode,
    pub content_type: Option<String>,
    pub headers: HeaderMap,
    pub body: Value,
}

/// A response whose body is not JSON, such as a download.
#[derive(Debug)]
pub struct RawResponse {
    pub status: StatusCode,
    pub headers: HeaderMap,
    pub body: Vec<u8>,
}

impl RawResponse {
    /// The response with its body parsed as JSON.
    pub fn json(self) -> TestResponse {
        let content_type = self
            .headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let body = if self.body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&self.body).expect("JSON body")
        };
        TestResponse {
            status: self.status,
            content_type,
            headers: self.headers,
            body,
        }
    }
}

/// The callers of a list whose items have a read action of their own
/// ([`TestApp::list_callers`]): such a list answers only a caller who may
/// also read what it returns (ADR 0071, ADR 0077), so only `reading` gets a
/// page that holds an item.
pub struct ListCallers {
    /// Allowed the list action alone.
    pub listing: TestUser,
    /// Allowed the list and read actions, and denied the read action.
    pub denied_reading: TestUser,
    /// Allowed the list and read actions.
    pub reading: TestUser,
}

/// A signed-in user and their tokens.
#[derive(Debug, Clone)]
pub struct TestUser {
    pub id: String,
    pub email: String,
    pub access_token: String,
    pub refresh_token: String,
}

impl TestUser {
    /// The user with `email`, by the session that signing up or in began.
    pub fn from_session(email: &str, session: &Value) -> Self {
        let field = |name: &str| {
            session[name]
                .as_str()
                .unwrap_or_else(|| panic!("no {name} in {session}"))
                .to_owned()
        };
        Self {
            id: field("userId"),
            email: email.to_owned(),
            access_token: field("accessToken"),
            refresh_token: field("refreshToken"),
        }
    }

    pub fn uuid(&self) -> Uuid {
        Uuid::parse_str(&self.id).expect("a UUID")
    }

    /// A caller with an identity provider's token, before the server knows
    /// who it names. `id` is unknown until a call tells.
    pub fn with_token(email: &str, access_token: String) -> Self {
        Self {
            id: String::new(),
            email: email.to_owned(),
            access_token,
            refresh_token: String::new(),
        }
    }
}

impl TestApp {
    pub async fn in_memory() -> Self {
        Self::with_settings(Settings::for_tests()).await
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
        let on = ["identity:ConnectedApps", r#"{"everyone": true}"#];
        SetRollout::from_args("bento", on.map(str::to_owned))
            .expect("a call that it knows")
            .run(&app.modules.features, Duration::from_secs(30))
            .await
            .expect("the feature is turned on");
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

    /// The app, serving GraphiQL (`APP_GRAPHIQL`) and answering
    /// introspection (`APP_GRAPHQL_INTROSPECTION`) as told. Every other
    /// test app has both off, as a deployment that sets neither.
    pub async fn with_graphql(graphiql: bool, introspection: bool) -> Self {
        let http = Http {
            graphiql,
            introspection,
            ..Http::default()
        };
        Self::build(Settings::for_tests(), http).await
    }

    /// The app, with GraphQL off (`APP_GRAPHQL`), and GraphiQL and
    /// introspection on, which `serve` refuses to start with.
    pub async fn without_graphql() -> Self {
        let http = Http {
            without_graphql: true,
            graphiql: true,
            introspection: true,
            ..Http::default()
        };
        Self::build(Settings::for_tests(), http).await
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
        provider: &FakeProvider,
        limits: RequestLimitsConfig,
    ) -> Self {
        let request_limits =
            RequestLimits::new(&limits, AttemptKeys::random(), RequestCounters::in_memory())
                .expect("valid limits");
        let http = Http {
            request_limits: Some(request_limits),
            ..Http::default()
        };
        let settings = Settings::for_tests().with_provider(provider.settings());
        Self::build(settings, http).await
    }

    /// The same as [`Self::with_request_limits`], counted by `counters`,
    /// which another app may share, as instances share a cache server.
    pub async fn with_request_limits_counted_by(
        limits: RequestLimitsConfig,
        routes: Vec<RouteLimit>,
        counters: RequestCounters,
    ) -> Self {
        let settings = Settings::for_tests();
        let http = Http {
            request_limits: Some(request_limits(&settings, &limits, routes, counters)),
            ..Http::default()
        };
        Self::build(settings, http).await
    }

    /// The app, serving the REST API's OpenAPI document (`APP_OPENAPI`).
    /// Every other test app has it off, as a deployment that does not set
    /// it.
    pub async fn with_openapi() -> Self {
        let http = Http {
            openapi: true,
            ..Http::default()
        };
        Self::build(Settings::for_tests(), http).await
    }

    /// The app, keeping callers' windows of read-your-writes in `windows`,
    /// as it does when a module reads a replica. Its in-memory stores have
    /// no replica, so a window changes no answer: ask `windows` which are
    /// open.
    pub async fn with_read_your_writes(windows: ReadYourWrites) -> Self {
        let http = Http {
            read_your_writes: Some(windows),
            ..Http::default()
        };
        Self::build(Settings::for_tests(), http).await
    }

    /// The same, with the limits on requests that `limits` sets too,
    /// counted in memory.
    pub async fn with_read_your_writes_and_request_limits(
        windows: ReadYourWrites,
        limits: RequestLimitsConfig,
    ) -> Self {
        let settings = Settings::for_tests();
        let counters = RequestCounters::in_memory();
        let http = Http {
            read_your_writes: Some(windows),
            request_limits: Some(request_limits(&settings, &limits, Vec::new(), counters)),
            ..Http::default()
        };
        Self::build(settings, http).await
    }

    /// The app, with explicit timeout and CORS settings.
    pub async fn with_request_timeout_and_cors(
        request_timeout: Duration,
        origins: &[&str],
    ) -> Self {
        let origins = origins
            .iter()
            .map(|origin| HeaderValue::from_str(origin).expect("an origin"))
            .collect();
        let settings = Settings {
            request_timeout,
            ..Settings::for_tests()
        };
        let http = Http {
            cors_allowed_origins: origins,
            ..Http::default()
        };
        Self::build(settings, http).await
    }

    /// The app, with `revoked` as its list of revoked access tokens, which
    /// a test may make fail.
    pub async fn with_revoked_tokens(revoked: Arc<dyn RevokedTokens>) -> Self {
        Self::build_with(Settings::for_tests(), Http::default(), revoked).await
    }

    /// As [`TestApp::with_revoked_tokens`], whose requests time out after
    /// `request_timeout`.
    pub async fn with_revoked_tokens_and_request_timeout(
        revoked: Arc<dyn RevokedTokens>,
        request_timeout: Duration,
    ) -> Self {
        let settings = Settings {
            request_timeout,
            ..Settings::for_tests()
        };
        Self::build_with(settings, Http::default(), revoked).await
    }

    async fn with_settings(settings: Settings) -> Self {
        Self::build(settings, Http::default()).await
    }

    /// The app, whose requests time out after `settings.request_timeout`,
    /// as the erasure of a deleted user's data expects.
    async fn build(settings: Settings, http: Http) -> Self {
        Self::build_with(settings, http, Arc::new(InMemoryRevokedTokens::default())).await
    }

    async fn build_with(settings: Settings, http: Http, revoked: Arc<dyn RevokedTokens>) -> Self {
        let mail_server = Arc::new(MailServer::default());
        let clock = Arc::new(TestClock::default());
        let blobs = CountedBlobs {
            memory: InMemoryBlobStore::with_clock(clock.clone()),
            read: Arc::default(),
        };
        let app_documents = InMemoryAppDocuments::default();
        let orders = Arc::new(InMemoryOrderRepository::default());
        let request_timeout = settings.request_timeout;
        let modules = server::program_with(Orders {
            in_memory: orders.clone(),
        })
        .in_memory(InMemory {
            settings,
            email: mail_server.clone(),
            blobs: Arc::new(blobs.clone()),
            clock: clock.clone(),
            revoked_tokens: revoked,
            app_documents: Arc::new(app_documents.clone()),
        })
        .await
        .expect("the modules start");
        let health = Health::default();
        let router = App {
            modules: modules.clone(),
            health: health.clone(),
            request_timeout,
            client_ip: ClientIp::Header(HeaderName::from_static(CLIENT_IP_HEADER)),
            files: Some(FileLimits {
                max_bytes: MAX_UPLOAD_BYTES,
                max_uploads: MAX_UPLOADS,
                max_downloads: MAX_DOWNLOADS,
            }),
            cors_allowed_origins: http.cors_allowed_origins,
            graphql: !http.without_graphql,
            graphiql: http.graphiql,
            introspection: http.introspection,
            openapi: http.openapi,
            request_limits: http.request_limits.unwrap_or_else(RequestLimits::off),
            read_your_writes: http.read_your_writes,
        }
        .router();
        Self {
            router,
            modules,
            health,
            mail_server,
            orders,
            sent: Mutex::default(),
            clock,
            blobs,
            app_documents,
        }
    }

    /// The modules, to do what a request that is still running would, past
    /// the checks it made when it began.
    pub fn modules(&self) -> &Modules {
        &self.modules
    }

    /// Begins to stop, as `bento serve` does on SIGTERM, for as long as the
    /// test runs: `APP_SHUTDOWN_DELAY_SECS` is the time between this and
    /// when the server stops accepting connections.
    pub fn begin_stopping(&self) {
        self.health.stop();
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
            self.clock.now(),
            None,
        );
        self.orders.insert(&order).await.expect("stored");
        id.as_uuid()
    }

    /// What erases a deleted user's orders in this app.
    pub fn orders_eraser(&self) -> Arc<dyn UserEraser> {
        Arc::new(EraseCustomerOrders::new(self.orders.clone()))
    }

    /// Moves the app's clock `by` further into the future, as time passing
    /// would: jobs that wait until then are due. Access tokens issued
    /// before may expire: sign in again.
    pub fn advance(&self, by: TimeDelta) {
        *self.clock.0.lock().unwrap_or_else(PoisonError::into_inner) += by;
    }

    /// The time on the app's clock, as far as [`advance`](Self::advance)
    /// moved it.
    pub fn now(&self) -> Timestamp {
        self.clock.now()
    }

    /// How many files' contents are stored.
    pub fn file_contents(&self) -> usize {
        self.blobs.memory.len()
    }

    /// Stores `content` under `key`, with no file record that names it, as
    /// an upload that failed may leave it.
    pub async fn store_content(&self, key: &str, content: &[u8]) {
        let key = BlobKey::parse(key).expect("a key");
        let content = Content::from(content.to_vec());
        self.blobs.memory.put(&key, content).await.expect("stored");
    }

    /// How many bytes of files' contents have been read, all in all.
    pub fn file_bytes_read(&self) -> usize {
        self.blobs.read.load(SeqCst)
    }

    /// Deletes what is kept past its retention period, as the server's
    /// sweeper does every hour, and returns what it deleted.
    pub async fn sweep(&self) -> Swept {
        let (_running, shutdown) = watch::channel(false);
        Sweeper::new(&self.modules).sweep(&shutdown).await
    }

    /// Queues a job for each email that no job has sent though it was due a
    /// while ago, as the server's sweeper does every minute, and returns how
    /// many there were.
    pub async fn requeue_emails(&self) -> u32 {
        let (_running, shutdown) = watch::channel(false);
        Sweeper::new(&self.modules).requeue_emails(&shutdown).await
    }

    pub async fn get(&self, uri: &str) -> TestResponse {
        self.send(Method::GET, uri, None, None).await
    }

    pub async fn get_as(&self, user: &TestUser, uri: &str) -> TestResponse {
        self.send(Method::GET, uri, None, Some(&bearer(user))).await
    }

    /// GET as `user`, calling from the address `ip`.
    pub async fn get_as_from(&self, user: &TestUser, uri: &str, ip: &str) -> TestResponse {
        let headers = [
            (header::AUTHORIZATION, bearer(user)),
            (HeaderName::from_static(CLIENT_IP_HEADER), ip.to_owned()),
        ];
        self.send_with(Method::GET, uri, None, &headers).await
    }

    pub async fn post(&self, uri: &str, body: Value) -> TestResponse {
        self.send(Method::POST, uri, Some(body.to_string()), None)
            .await
    }

    pub async fn post_as(&self, user: &TestUser, uri: &str, body: Value) -> TestResponse {
        self.send(
            Method::POST,
            uri,
            Some(body.to_string()),
            Some(&bearer(user)),
        )
        .await
    }

    /// POST without a body.
    pub async fn post_empty(&self, uri: &str) -> TestResponse {
        self.send(Method::POST, uri, None, None).await
    }

    pub async fn post_empty_as(&self, user: &TestUser, uri: &str) -> TestResponse {
        self.send(Method::POST, uri, None, Some(&bearer(user)))
            .await
    }

    /// POST a raw (possibly invalid) JSON body.
    pub async fn post_raw(&self, uri: &str, body: &str) -> TestResponse {
        self.send(Method::POST, uri, Some(body.to_owned()), None)
            .await
    }

    pub async fn put_as(&self, user: &TestUser, uri: &str) -> TestResponse {
        self.send(Method::PUT, uri, None, Some(&bearer(user))).await
    }

    /// PUT a JSON body as `user`.
    pub async fn put_json_as(&self, user: &TestUser, uri: &str, body: Value) -> TestResponse {
        self.send(
            Method::PUT,
            uri,
            Some(body.to_string()),
            Some(&bearer(user)),
        )
        .await
    }

    pub async fn delete_as(&self, user: &TestUser, uri: &str) -> TestResponse {
        self.send(Method::DELETE, uri, None, Some(&bearer(user)))
            .await
    }

    /// POSTs `content` as the raw body, as `user`, with `content_type` as
    /// its `Content-Type` if given.
    pub async fn upload_as(
        &self,
        user: &TestUser,
        uri: &str,
        content_type: Option<&str>,
        content: &[u8],
    ) -> TestResponse {
        let mut headers = vec![(header::AUTHORIZATION, bearer(user))];
        if let Some(content_type) = content_type {
            headers.push((header::CONTENT_TYPE, content_type.to_owned()));
        }
        self.send_raw(Method::POST, uri, Body::from(content.to_vec()), &headers)
            .await
            .json()
    }

    /// GETs a body that is not JSON, such as a file's content, as `user`.
    pub async fn download_as(&self, user: &TestUser, uri: &str) -> RawResponse {
        let headers = [(header::AUTHORIZATION, bearer(user))];
        self.send_raw(Method::GET, uri, Body::empty(), &headers)
            .await
    }

    /// Runs a GraphQL operation anonymously and returns the whole response
    /// (`{ "data": ..., "errors": [...] }`).
    pub async fn graphql(&self, query: &str, variables: Value) -> Value {
        self.run_graphql(query, variables, None).await.body
    }

    /// Runs a GraphQL operation as `user`.
    pub async fn graphql_as(&self, user: &TestUser, query: &str, variables: Value) -> Value {
        self.run_graphql(query, variables, Some(&bearer(user)))
            .await
            .body
    }

    /// Runs a GraphQL operation as `user`, and returns the whole HTTP
    /// response, headers included.
    pub async fn graphql_response_as(
        &self,
        user: &TestUser,
        query: &str,
        variables: Value,
    ) -> TestResponse {
        self.run_graphql(query, variables, Some(&bearer(user)))
            .await
    }

    async fn run_graphql(
        &self,
        query: &str,
        variables: Value,
        authorization: Option<&str>,
    ) -> TestResponse {
        let body = json!({ "query": query, "variables": variables }).to_string();
        let response = self
            .send(Method::POST, "/graphql", Some(body), authorization)
            .await;
        assert_eq!(response.status, StatusCode::OK, "{response:?}");
        response
    }

    /// Signs a user up over REST.
    pub async fn sign_up(&self, email: &str) -> TestUser {
        let response = self
            .post(
                "/api/v1/auth/sign-up",
                json!({ "email": email, "name": "Ada Lovelace", "password": PASSWORD }),
            )
            .await;
        assert_eq!(response.status, StatusCode::CREATED, "{response:?}");
        TestUser::from_session(email, &response.body)
    }

    pub async fn sign_in(&self, email: &str, password: &str) -> TestResponse {
        self.post(
            "/api/v1/auth/sign-in",
            json!({ "email": email, "password": password }),
        )
        .await
    }

    /// Exchanges the user's refresh token for new tokens.
    pub async fn refresh(&self, user: &TestUser) -> TestUser {
        let response = self
            .post(
                "/api/v1/auth/refresh",
                json!({ "refreshToken": user.refresh_token }),
            )
            .await;
        assert_eq!(response.status, StatusCode::OK, "{response:?}");
        TestUser::from_session(&user.email, &response.body)
    }

    /// Signs a user up and gives them `role` the way `bento grant-role`
    /// does. It applies from their next request.
    pub async fn user_with_role(&self, email: &str, role: &str) -> TestUser {
        let user = self.sign_up(email).await;
        self.give_role(user.uuid(), role).await;
        user
    }

    /// Gives the user `id` the `role`, the way `bento grant-role` does. It
    /// applies from their next request.
    pub async fn give_role(&self, id: Uuid, role: &str) {
        self.modules
            .access
            .assign_role
            .execute(&Actor::system(), Principal::User(id), role)
            .await
            .expect("granting the role");
    }

    pub async fn admin(&self, email: &str) -> TestUser {
        self.user_with_role(email, "admin").await
    }

    /// Creates a policy as `admin` and attaches it to `role`, creating the
    /// role if needed. It applies from its holders' next request.
    pub async fn grant(&self, admin: &TestUser, role: &str, policy: &str, document: Value) {
        let put = self
            .put_json_as(
                admin,
                &format!("/api/v1/policies/{policy}"),
                json!({ "description": "Test policy.", "document": document }),
            )
            .await;
        assert_eq!(put.status, StatusCode::OK, "{put:?}");
        let roles = self.get_as(admin, "/api/v1/roles").await;
        if !names(&roles.body).contains(&role) {
            let created = self
                .put_json_as(admin, &format!("/api/v1/roles/{role}"), json!({}))
                .await;
            assert_eq!(created.status, StatusCode::OK, "{created:?}");
        }
        let attached = self
            .put_as(admin, &format!("/api/v1/roles/{role}/policies/{policy}"))
            .await;
        assert_eq!(attached.status, StatusCode::NO_CONTENT, "{attached:?}");
    }

    /// Signs up the [`ListCallers`] of a list whose items have a read action
    /// of their own: `list` and `read` are its actions, such as
    /// `users:ListUsers` and `users:GetUser`, which policies that `admin`
    /// writes allow, or deny, on every resource. They apply from the
    /// callers' next request.
    pub async fn list_callers(&self, admin: &TestUser, list: &str, read: &str) -> ListCallers {
        let allow =
            |actions: Value| json!({ "Effect": "Allow", "Action": actions, "Resource": "*" });
        let deny_read = json!({ "Effect": "Deny", "Action": read, "Resource": "*" });
        ListCallers {
            listing: self
                .user_allowed(admin, "listing", json!([allow(json!(list))]))
                .await,
            denied_reading: self
                .user_allowed(
                    admin,
                    "denied_reading",
                    json!([allow(json!([list, read])), deny_read]),
                )
                .await,
            reading: self
                .user_allowed(admin, "reading", json!([allow(json!([list, read]))]))
                .await,
        }
    }

    /// Signs a user up as `<role>@example.com`, and gives them `role`, a
    /// role of their own, with one policy of the same name that holds
    /// `statements`.
    async fn user_allowed(&self, admin: &TestUser, role: &str, statements: Value) -> TestUser {
        self.grant(admin, role, role, json!({ "Statement": statements }))
            .await;
        self.user_with_role(&format!("{role}@example.com"), role)
            .await
    }

    /// A list as `user` reads it: over REST at `uri`, and over GraphQL with
    /// `query`.
    pub async fn list_as(&self, user: &TestUser, uri: &str, query: &str) -> (TestResponse, Value) {
        (
            self.get_as(user, uri).await,
            self.graphql_as(user, query, json!({})).await,
        )
    }

    /// Queues `job` as a module would, and returns its id.
    pub async fn enqueue(&self, job: NewJob) -> Uuid {
        self.modules
            .jobs
            .enqueue_job
            .execute(job, None)
            .await
            .expect("queuing the job")
    }

    /// Runs the jobs that are due, and any that they queue, as the server's
    /// worker does. Returns how many tries ran, leaving out those of emails,
    /// since every user who signs up is sent one, and those of the daily
    /// sweep of unused contents, whose pass each [`sweep`](Self::sweep)
    /// queues for the next 00:00 UTC.
    pub async fn run_jobs(&self) -> usize {
        let worker = Worker::new(
            &self.modules.jobs,
            self.modules.job_handlers.clone(),
            NonZeroU32::new(16).expect("not zero"),
        );
        let mut ran = 0;
        loop {
            // The jobs of emails, which no request waits for.
            self.modules.queue.settled().await;
            let tries = worker.run_due().await;
            if tries.is_empty() {
                return ran;
            }
            ran += tries
                .iter()
                .filter(|kind| ![SEND_EMAIL, SWEEP_UNUSED_CONTENT].contains(kind))
                .count();
        }
    }

    /// Runs the jobs that are due, which send the queued emails, and returns
    /// every email delivered so far.
    pub async fn emails(&self) -> Vec<Email> {
        self.run_jobs().await;
        let mut sent = self.sent.lock().expect("not poisoned");
        sent.extend(self.mail_server.mailbox.take());
        sent.clone()
    }

    /// Has the mail server refuse every email from now on, for good
    /// (`DeliveryError::permanent`), for now (`DeliveryError::temporary`) or
    /// because of who sends it (`DeliveryError::sender_refused`), with a
    /// reply that repeats the address.
    pub fn refuse_emails(&self, refusal: Refusal) {
        self.set_refusal(Some(refusal));
    }

    /// Has the mail server take every email again.
    pub fn accept_emails(&self) {
        self.set_refusal(None);
    }

    fn set_refusal(&self, refusal: Option<Refusal>) {
        *self
            .mail_server
            .refusal
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = refusal;
    }

    /// The token in the last `page` link (`verify-email`, `reset-password`)
    /// emailed to `to`.
    pub async fn emailed_token(&self, to: &str, page: &str) -> String {
        let marker = format!("/{page}#token=");
        self.emails()
            .await
            .iter()
            .rev()
            .filter(|email| email.to().as_str() == to)
            .find_map(|email| {
                let start = email.body().find(&marker)? + marker.len();
                email.body()[start..]
                    .split_whitespace()
                    .next()
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| panic!("no {page} link was emailed to {to}"))
    }

    /// Sends any request. `authorization` is the whole header value.
    pub async fn send(
        &self,
        method: Method,
        uri: &str,
        body: Option<String>,
        authorization: Option<&str>,
    ) -> TestResponse {
        let headers: Vec<(HeaderName, String)> = authorization
            .map(|value| (header::AUTHORIZATION, value.to_owned()))
            .into_iter()
            .collect();
        self.send_with(method, uri, body, &headers).await
    }

    /// Sends any request, with these headers and a JSON body if given.
    pub async fn send_with(
        &self,
        method: Method,
        uri: &str,
        body: Option<String>,
        headers: &[(HeaderName, String)],
    ) -> TestResponse {
        let mut headers = headers.to_vec();
        let body = match body {
            Some(body) => {
                headers.push((header::CONTENT_TYPE, "application/json".to_owned()));
                Body::from(body)
            }
            None => Body::empty(),
        };
        self.send_raw(method, uri, body, &headers).await.json()
    }

    /// Sends any request, with these headers, and returns the body as it is.
    pub async fn send_raw(
        &self,
        method: Method,
        uri: &str,
        body: Body,
        headers: &[(HeaderName, String)],
    ) -> RawResponse {
        let response = self.send_unread(method, uri, body, headers).await;
        let status = response.status();
        let headers = response.headers().clone();
        let body = response
            .into_body()
            .collect()
            .await
            .expect("readable body")
            .to_bytes()
            .to_vec();
        RawResponse {
            status,
            headers,
            body,
        }
    }

    /// Sends a request, and returns the answer with its body still to come.
    pub async fn send_unread(
        &self,
        method: Method,
        uri: &str,
        body: Body,
        headers: &[(HeaderName, String)],
    ) -> Response {
        let mut request = Request::builder().method(method).uri(uri);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        self.router
            .clone()
            .oneshot(request.body(body).expect("valid request"))
            .await
            .expect("the router never fails")
    }
}

pub fn bearer(user: &TestUser) -> String {
    format!("Bearer {}", user.access_token)
}

/// The `name` of each item of a JSON list, such as roles or policies.
pub fn names(list: &Value) -> Vec<&str> {
    list.as_array()
        .expect("a list")
        .iter()
        .filter_map(|item| item["name"].as_str())
        .collect()
}
