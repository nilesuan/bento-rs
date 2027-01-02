//! The names in what the server exports are a promise (ADR 0110), which the
//! tables under "Stable names" in docs/product/observability-plan.md make.
//! This does what is recorded, and compares what comes out with them. No
//! secret may come out with it, nor reach a line of the log, however much
//! the log is asked to say, so it looks for those that it used too.
//!
//! It is a test binary of its own because the server takes its meter from
//! the process's provider, which every other test would write to as well.

// This is a test: a panic in it, or in a helper of it, fails it, as it
// should (ADR 0063).
#![allow(clippy::indexing_slicing, clippy::panic, clippy::string_slice)]

use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read as _, Seek as _},
    num::NonZeroU32,
    sync::Arc,
    time::Duration,
};

use async_trait::async_trait;
use axum::{
    body::Body,
    http::{HeaderName, Method, StatusCode, header},
};
use framework::{
    Bento, CountedFlags, Handlers, Host, Manifest, Module, NoFields, Parts, Service, Settings,
    Worker, report_backlogs, report_pools,
};
use identity_domain::Limit;
use kernel::{
    Actor, AppError, Clock as _, Feature, FeatureFlags as _, Job, JobHandler, JobKind, NewJob,
    Schedule, SystemClock, TimeDelta, When,
    testing::{FakeFeatures, webhook_headers},
    webhooks::{Check, Delivery, IncomingWebhook},
};
use opentelemetry::{KeyValue, Value, global, trace::TracerProvider as _};
use opentelemetry_sdk::{
    metrics::{
        InMemoryMetricExporter, SdkMeterProvider,
        data::{AggregatedMetrics, MetricData, ResourceMetrics},
    },
    trace::{InMemorySpanExporter, SdkTracerProvider, SpanData},
};
use platform::{
    config::Config,
    crypto::EncryptedColumn,
    environment::Environment,
    resources::{Opening, Resources},
    telemetry::RESOURCE_ATTRIBUTES,
    testing::unread_module_keys,
};
use serde_json::json;
use sqlx::PgPool;
use tracing_subscriber::{EnvFilter, Layer as _, filter::LevelFilter, fmt, layer::SubscriberExt};
use users_domain::{
    authorization::{ALL_USERS, LIST_USERS},
    jobs::ERASE_USER_DATA,
};
use uuid::Uuid;

// The end-to-end tests' app: this uses a part of its helpers, and of what it
// takes from `testing`.
#[allow(dead_code, unused_imports)]
#[path = "api/support.rs"]
mod support;

use support::{
    APP, APP_CHALLENGE, APP_RESOURCE, APP_RETURN, APP_VERIFIER, CLIENT_IP_HEADER, PASSWORD,
    TestApp, TestResponse, TestUser,
};

/// A column that a module of the test's encrypts.
const NOTE: EncryptedColumn =
    EncryptedColumn::new("tests.things", "encrypted_note").in_place_of("note");

#[tokio::test]
async fn the_server_exports_the_names_that_are_promised_and_no_other() {
    let spans = InMemorySpanExporter::default();
    let tracer = SdkTracerProvider::builder()
        .with_simple_exporter(spans.clone())
        .build()
        .tracer("test");
    // Without what the layer adds to spans by itself, which is its own to
    // name: where the code is, the thread, the target, how long the span was
    // idle, and what went wrong within it.
    let layer = tracing_opentelemetry::layer()
        .with_tracer(tracer)
        .with_location(false)
        .with_threads(false)
        .with_target(false)
        .with_tracked_inactivity(false)
        .with_error_records_to_exceptions(false);
    let log = Arc::new(tempfile::tempfile().expect("a file"));
    let subscriber = tracing_subscriber::registry()
        .with(layer.with_filter(EnvFilter::new("info")))
        // All that the log can say, of every crate.
        .with(
            fmt::layer()
                .with_ansi(false)
                .with_writer(log.clone())
                .with_filter(LevelFilter::TRACE),
        );
    tracing::subscriber::set_global_default(subscriber).expect("no other subscriber");
    let metrics = InMemoryMetricExporter::default();
    let meters = SdkMeterProvider::builder()
        .with_periodic_exporter(metrics.clone())
        .build();
    global::set_meter_provider(meters.clone());

    do_what_is_recorded().await;
    let mut hidden = connect_an_app().await;
    for webhook in WEBHOOKS {
        hidden.extend(hear_from_the_sender_of(webhook).await);
    }
    // On another thread: this one runs what the gauges of what waits read.
    tokio::task::spawn_blocking(move || meters.force_flush())
        .await
        .expect("no panic")
        .expect("the metrics are exported");

    let spans = spans.get_finished_spans().expect("spans");
    let metrics = metrics.get_finished_metrics().expect("metrics");
    let mut lines = String::new();
    let mut log = &*log;
    log.rewind().expect("the file's start");
    log.read_to_string(&mut lines).expect("text");
    // What a secret could have come with is there.
    for event in [
        "a sign-in was refused",
        "a refresh token was used twice",
        "an app's code was used twice",
        "change recorded",
        "a webhook's request was refused",
        "a webhook's sender signed a request that its module cannot read",
        "the delivery was taken before",
        "the parcels' module is at fault",
    ] {
        assert!(lines.contains(event), "no {event:?} in the log:\n{lines}");
    }
    for (recorded, what) in [
        (format!("{spans:?}"), "a span"),
        (format!("{metrics:?}"), "a metric"),
        (lines, "the log"),
    ] {
        for (value, name) in &hidden {
            assert!(!recorded.contains(value), "{what} holds {name}");
        }
    }

    let plan = Plan::read();
    let promised = plan.promises();
    let exported = plan.facts_of(&spans, &metrics);
    let missing: Vec<_> = promised.difference(&exported).collect();
    let unlisted: Vec<_> = exported.difference(&promised).collect();
    assert!(
        missing.is_empty() && unlisted.is_empty(),
        "docs/product/observability-plan.md, \"Stable names\", and the server differ.\n\
         Promised, and not exported: {missing:#?}\n\
         Exported, and not promised: {unlisted:#?}\n\
         A promised name changes only as ADR 0110 says. A new one gets a row there, and \
         do_what_is_recorded() here does what records it."
    );
    // `platform` holds each export to this list of them.
    assert_eq!(
        plan.resource
            .keys()
            .map(String::as_str)
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(RESOURCE_ATTRIBUTES),
        "docs/product/observability-plan.md, \"Resource attributes\", and RESOURCE_ATTRIBUTES, in \
         platform's telemetry.rs"
    );
}

/// Has the server record what the plan lists: every span, metric and
/// attribute, and every value of those that take a few. The test sees only
/// what this causes, so what records a new signal is done here too.
async fn do_what_is_recorded() {
    let once = Some(Limit {
        max: NonZeroU32::MIN,
        window: TimeDelta::minutes(15),
    });
    let app = TestApp::with_apps_and_attempt_limits(|limits| {
        limits.sign_in.per_address = once;
        limits.sign_up.per_address = once;
        limits.password_reset.per_address = once;
        limits.reset_link.per_account = once;
        limits.password_change.per_address = once;
        limits.email_verification.per_address = once;
        limits.client_credentials.per_address = once;
        limits.connect_app.per_address = once;
    })
    .await;

    // Requests, and an attempt refused in each flow that has a limit.
    let email = "ada@example.com";
    let sign_up = json!({ "email": email, "name": "Ada", "password": PASSWORD }).to_string();
    let signed_up = post(&app, "/api/v1/auth/sign-up", &sign_up, None).await;
    assert_eq!(signed_up.status, StatusCode::CREATED, "{signed_up:?}");
    let token = signed_up.body["accessToken"].as_str();
    let sign_in = json!({ "email": email, "password": PASSWORD }).to_string();
    let reset = json!({ "email": email }).to_string();
    // A wrong one, which leaves the session that the token is of.
    let change = json!({ "currentPassword": "a wrong guess", "newPassword": PASSWORD });
    let change = change.to_string();
    let client = "grant_type=client_credentials&client_id=an-id&client_secret=a-secret";
    for (uri, body, token) in [
        ("/api/v1/auth/sign-up", sign_up.as_str(), None),
        ("/api/v1/auth/sign-in", &sign_in, None),
        ("/api/v1/auth/request-password-reset", &reset, None),
        ("/api/v1/auth/change-password", &change, token),
        ("/api/v1/auth/resend-verification", "", token),
        ("/api/v1/auth/token", client, None),
    ] {
        post(&app, uri, body, token).await;
        let refused = post(&app, uri, body, token).await;
        assert_eq!(
            refused.status,
            StatusCode::TOO_MANY_REQUESTS,
            "{uri}: {refused:?}"
        );
    }

    // The link that the request for a reset had emailed lets somebody try a
    // password: here the address, which is refused, so the link works on.
    let link = app.emailed_token(email, "reset-password").await;
    let set = json!({ "token": link, "password": email }).to_string();
    for status in [
        StatusCode::UNPROCESSABLE_ENTITY,
        StatusCode::TOO_MANY_REQUESTS,
    ] {
        let refused = post(&app, "/api/v1/auth/reset-password", &set, None).await;
        assert_eq!(refused.status, status, "{refused:?}");
    }

    // The page where a person lets an app in asks with a GET.
    let ip = "203.0.113.7";
    for status in [StatusCode::OK, StatusCode::TOO_MANY_REQUESTS] {
        let headers = [(HeaderName::from_static(CLIENT_IP_HEADER), ip.to_owned())];
        let asked = app
            .send_with(Method::GET, &authorize(), None, &headers)
            .await;
        assert_eq!(asked.status, status, "{asked:?}");
    }

    // A request denied to each kind of caller: to a user by a use case of
    // the access module's own, and to an anonymous caller by another
    // module's. Each asks the authorizer that counts.
    let ada = TestUser::from_session(email, &signed_up.body);
    let policies = app.get_as(&ada, "/api/v1/policies").await;
    assert_eq!(policies.status, StatusCode::FORBIDDEN, "{policies:?}");
    let users = app.get("/api/v1/users").await;
    assert_eq!(users.status, StatusCode::UNAUTHORIZED, "{users:?}");
    let robot = Actor::service_account(Uuid::now_v7());
    let authorizer = &app.modules().access.authorizer;
    let denied = authorizer
        .authorize(&robot, &LIST_USERS.on(ALL_USERS))
        .await;
    assert!(denied.is_err());

    // A GraphQL operation of each type. The schema has no subscriptions, so
    // that one fails.
    for query in [
        "query Named { __typename }",
        "mutation { __typename }",
        "subscription { __typename }",
    ] {
        let answer = app.graphql(query, json!({})).await;
        assert!(answer.is_object(), "{query}: {answer}");
    }

    // A check of a feature that is off, with the flags that the modules are
    // given, and of one that is on, which none of theirs is.
    let (on, off) = (Feature::new("tests:On", ""), Feature::new("tests:Off", ""));
    let caller = Actor::anonymous();
    assert!(!app.modules().features.flags.is_on(&caller, off).await);
    let flags = CountedFlags::new(Arc::new(FakeFeatures::on(&[on])));
    assert!(flags.is_on(&caller, on).await);

    // A try of a job for each way that one can end.
    let mut handlers = Handlers::default();
    handlers
        .add([(ERASE_USER_DATA, Arc::new(AsTold) as Arc<dyn JobHandler>)])
        .expect("one handler");
    for end in ["done", "retried", "dead", "put_off"] {
        app.enqueue(NewJob::new(ERASE_USER_DATA, &end).expect("a payload"))
            .await;
    }
    let at_once = NonZeroU32::new(100).expect("a number of jobs");
    let worker = Worker::new(&app.modules().jobs, handlers, at_once);
    worker.run_due().await;
    // A value that does not count, since somebody put it there readable. It
    // takes no key to see that, so no database is asked for one.
    let pool = PgPool::connect_lazy("postgres://localhost/app").expect("a pool");
    let keys = unread_module_keys(&pool, "tests", &[NOTE] as &'static [_]);
    let opener = keys.to_read([None::<i32>]).await.expect("no key");
    let row = opener.row(Uuid::now_v7(), None);
    assert!(row.open_in_place(&NOTE, None, Some("typed in")).is_err());
    // What became of two times of a schedule, which no module of this program
    // has: its job is queued, and still waits when the next time comes.
    let clockwork = Service {
        name: "clockwork",
        version: "1.2.3",
        commit: None,
    };
    let clockwork = Bento::new(clockwork).module(Clockwork).build();
    let clockwork = testing::TestApp::of(&clockwork).await;
    for queued in [1, 0] {
        clockwork.advance(TimeDelta::minutes(1));
        assert_eq!(clockwork.queue_scheduled_jobs().await.len(), queued);
    }
    // How many jobs and emails wait, how many jobs are dead, and how long ago
    // a schedule last had one.
    report_backlogs(clockwork.modules());
    // How full the pool of a database is, to which nothing connects.
    let config = Config::from_lookup("tests", &["orders"], |name| match name {
        "DATABASE_URL" => Some("postgres://localhost/app".to_owned()),
        "AUTH_JWT_SECRET" => Some("a-secret-of-at-least-thirty-two-bytes".to_owned()),
        _ => None,
    })
    .expect("a valid configuration");
    let resources = Resources::new(&config, Opening::OnFirstUse).expect("a pool");
    report_pools(&Arc::new(resources));

    // A request that the server fails: a readiness check while it stops.
    app.begin_stopping();
    let stopping = app.get("/health/ready").await;
    assert_eq!(stopping.status, StatusCode::SERVICE_UNAVAILABLE);
}

/// What the page where a person lets an app in asks and answers, for the
/// request that the app opened it with.
fn authorize() -> String {
    let request = [
        ("response_type", "code"),
        ("client_id", APP),
        ("redirect_uri", APP_RETURN),
        ("code_challenge", APP_CHALLENGE),
        ("code_challenge_method", "S256"),
        ("resource", APP_RESOURCE),
        ("state", "the-state-of-the-app"),
    ];
    let request = serde_urlencoded::to_string(request).expect("a query");
    format!("/api/v1/auth/authorize?{request}")
}

/// Has a person let an app into their account, with all that can go wrong
/// on the way and is logged: a wrong password, and a refresh token and a
/// code that come back, each of which ends the connection. Returns each
/// secret that was used, and what it is.
async fn connect_an_app() -> Vec<(String, &'static str)> {
    let app = TestApp::with_apps().await;
    let ada = app.sign_up("ada@example.com").await;
    let mut hidden = vec![
        (PASSWORD.to_owned(), "a password"),
        ("hunter2".to_owned(), "a wrong password"),
        (APP_VERIFIER.to_owned(), "the app's PKCE secret"),
        ("the-state-of-the-app".to_owned(), "the app's state"),
        (ada.access_token.clone(), "a person's access token"),
        (ada.refresh_token.clone(), "a person's refresh token"),
    ];
    let asked = app.get(&authorize()).await;
    assert_eq!(asked.status, StatusCode::OK, "{asked:?}");
    let says = async |password: &str| {
        let person = json!({ "email": ada.email, "password": password });
        app.post(&authorize(), person).await
    };
    let wrong = says("hunter2").await;
    assert_eq!(wrong.status, StatusCode::UNAUTHORIZED, "{wrong:?}");

    for comes_back in ["refresh_token", "code"] {
        let yes = says(PASSWORD).await;
        assert_eq!(yes.status, StatusCode::OK, "{yes:?}");
        let back = yes.body["returnUrl"].as_str().expect("an address");
        let (_, code) = back.split_once("?code=").expect("a code");
        let (code, _) = code.split_once('&').expect("more after it");
        hidden.push((code.to_owned(), "a code"));

        let code = format!(
            "grant_type=authorization_code&client_id={APP}&code={code}\
             &code_verifier={APP_VERIFIER}&redirect_uri={APP_RETURN}&resource={APP_RESOURCE}"
        );
        let mut grants = vec![code];
        // The code, then the refresh token that it was exchanged for.
        for _ in 0..2 {
            let grant = grants.last().expect("a code");
            let granted = post(&app, "/api/v1/auth/token", grant, None).await;
            assert_eq!(granted.status, StatusCode::OK, "{granted:?}");
            let token = |name: &str| granted.body[name].as_str().expect("a token").to_owned();
            hidden.push((token("access_token"), "an app's access token"));
            let refresh = token("refresh_token");
            grants.push(format!(
                "grant_type=refresh_token&client_id={APP}&refresh_token={refresh}\
                 &resource={APP_RESOURCE}"
            ));
            hidden.push((refresh, "an app's refresh token"));
        }
        let used = grants
            .iter()
            .find(|grant| grant.contains(&format!("&{comes_back}=")));
        let used = used.expect("it was used");
        let refused = post(&app, "/api/v1/auth/token", used, None).await;
        assert_eq!(refused.body["error"], "invalid_grant", "{refused:?}");
    }
    hidden
}

/// A module of the test's that hears from other systems: from one that signs
/// what it sends, and from one that sends its secret along in a header.
const WEBHOOKS: [IncomingWebhook; 2] = [
    IncomingWebhook::new(
        Feature::new("parcels:News", "Hears from the carrier."),
        Check::GitHub,
        parcel_news,
    ),
    IncomingWebhook::new(
        Feature::new("parcels:OtherNews", "Hears from another carrier."),
        Check::GITLAB_TOKEN,
        parcel_news,
    ),
];
const REFRESH_PARCEL: JobKind = JobKind::new("parcels:Refresh");

/// Ends as the sender says it should.
fn parcel_news(delivery: &Delivery<'_>) -> Result<Option<NewJob>, AppError> {
    let (event, parcel, _): (&str, u32, &str) = delivery.json()?;
    match event {
        "delivered" => NewJob::new(REFRESH_PARCEL, &parcel).map(Some),
        "fails" => Err(AppError::internal("the parcels' module is at fault")),
        _ => Ok(None),
    }
}

struct Parcels;

impl Module for Parcels {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        Manifest::new("parcels")
            .jobs(&[REFRESH_PARCEL])
            .incoming_webhooks(&WEBHOOKS)
    }

    async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
        let handler = Arc::new(AsTold) as Arc<dyn JobHandler>;
        let parts = Parts::new(Default::default(), NoFields(), NoFields());
        Ok(parts.job_handlers([(REFRESH_PARCEL, handler)]))
    }
}

/// Has all become of a request that can, for the sender of `webhook`
/// (ADR 0227). Returns what no signal may hold: the secret, what it signs
/// with that, and of what it sends the id and the text.
async fn hear_from_the_sender_of(webhook: IncomingWebhook) -> Vec<(String, &'static str)> {
    let secret = Uuid::now_v7().simple().to_string();
    let program = Bento::new(Service {
        name: "tests",
        version: "0.0.0",
        commit: None,
    });
    let variables = ["PARCELS_NEWS", "PARCELS_OTHER_NEWS"]
        .map(|name| (format!("{name}_WEBHOOK_SECRETS"), secret.clone()));
    let options = testing::Options {
        settings: Settings {
            environment: Environment::of(variables),
            ..Settings::for_tests()
        },
        ..testing::Options::default()
    };
    let app = testing::TestApp::with(&program.module(Parcels).build(), options).await;
    let admin = app.admin("admin@example.com").await;

    let mut hidden = vec![
        (secret.clone(), "a webhook's secret"),
        (
            "grace@example.com".to_owned(),
            "the text of a webhook's request",
        ),
    ];
    let uri = format!("/api/v1/incoming-webhooks/{}", webhook.name());
    let mut send = async |secret: &str, id: &str, body: String| {
        let headers = webhook_headers(webhook.check(), secret, id, SystemClock.now(), &body);
        let headers: Vec<_> = headers
            .into_iter()
            .map(|(name, value)| (HeaderName::from_static(name), value))
            .collect();
        for (_, value) in &headers {
            let signature = value.strip_prefix("sha256=").unwrap_or(value);
            hidden.push((signature.to_owned(), "a header of a webhook's request"));
        }
        let sent = app.send_raw(Method::POST, &uri, Body::from(body), &headers);
        sent.await.json()
    };
    let news = |event: &str| json!([event, 7, "grace@example.com"]).to_string();
    let id = || Uuid::now_v7().to_string();

    let off = send(&secret, &id(), news("delivered")).await;
    assert_eq!(off.status, StatusCode::NOT_FOUND, "{off:?}");
    app.turn_on(webhook.name()).await;
    let delivery = id();
    for outcome in ["accepted", "repeated"] {
        let taken = send(&secret, &delivery, news("delivered")).await;
        assert_eq!(taken.body["outcome"], outcome, "{taken:?}");
    }
    let ignored = send(&secret, &id(), news("scanned")).await;
    assert_eq!(ignored.body["outcome"], "ignored", "{ignored:?}");
    let too_large = "x".repeat(webhook.max_body() + 1);
    let other_secret = Uuid::now_v7().simple().to_string();
    let unreadable = r#"["delivered", "grace@example.com"]"#.to_owned();
    for (secret, body, status) in [
        (&other_secret, news("delivered"), StatusCode::UNAUTHORIZED),
        (&secret, too_large, StatusCode::PAYLOAD_TOO_LARGE),
        (&secret, unreadable, StatusCode::UNPROCESSABLE_ENTITY),
        (&secret, news("fails"), StatusCode::INTERNAL_SERVER_ERROR),
    ] {
        let refused = send(secret, &id(), body).await;
        assert_eq!(refused.status, status, "{refused:?}");
    }
    // Once no policy lets anyone send, as where an admin takes the built-in
    // one away.
    let everyone = "/api/v1/roles/anonymous/policies/JobsReceiveWebhooks";
    let taken_away = app.delete_as(&admin, everyone).await;
    assert!(taken_away.status.is_success(), "{taken_away:?}");
    let denied = send(&secret, &id(), news("delivered")).await;
    assert_eq!(denied.body["code"], "authentication.required", "{denied:?}");
    hidden
}

/// POSTs `body`, JSON or a form, from one address, with `token` if any.
async fn post(app: &TestApp, uri: &str, body: &str, token: Option<&str>) -> TestResponse {
    let content_type = if body.starts_with('{') {
        "application/json"
    } else {
        "application/x-www-form-urlencoded"
    };
    let mut headers = vec![
        (
            HeaderName::from_static(CLIENT_IP_HEADER),
            "203.0.113.7".to_owned(),
        ),
        (header::CONTENT_TYPE, content_type.to_owned()),
    ];
    if let Some(token) = token {
        headers.push((header::AUTHORIZATION, format!("Bearer {token}")));
    }
    app.send_raw(Method::POST, uri, Body::from(body.to_owned()), &headers)
        .await
        .json()
}

/// A module with something to do each minute.
struct Clockwork;

const TICK: JobKind = JobKind::new("clockwork:Tick");
const TICKS: &[Schedule] = &[Schedule::always(TICK, When::every_minutes(1))];

impl Module for Clockwork {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        Manifest::new("clockwork").jobs(&[TICK]).schedules(TICKS)
    }

    async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
        let parts = Parts::new(Default::default(), NoFields(), NoFields());
        Ok(parts.job_handlers([(TICK, Arc::new(AsTold) as Arc<dyn JobHandler>)]))
    }
}

/// Ends each try as its job's payload says.
struct AsTold;

#[async_trait]
impl JobHandler for AsTold {
    async fn handle(&self, job: &Job) -> Result<(), AppError> {
        match job.payload::<String>()?.as_str() {
            "done" => Ok(()),
            "retried" => Err(AppError::internal("the handler was told to fail")),
            "put_off" => Err(AppError::too_many_requests(
                "tests.busy",
                "told to wait",
                Duration::from_secs(60),
            )),
            _ => Err(AppError::validation("tests.told", "told to give up")),
        }
    }
}

/// The plan's tables of names.
struct Plan {
    spans: Table,
    metrics: Table,
    attributes: Table,
    /// What every export says it comes from.
    resource: Table,
}

/// The rows of a table, by the name in their first cell: their second cell,
/// and what their third lists as code.
type Table = BTreeMap<String, (String, BTreeSet<String>)>;

/// The types of an attribute's value, as the plan writes them: text, unless
/// the attribute's row says otherwise.
const TEXT: &str = "text";
const NUMBER: &str = "a whole number";

/// An attribute that was exported.
struct Recorded {
    key: String,
    kind: &'static str,
    value: String,
}

/// What there is to say of names, a fact a line: what two of these do not
/// share is what changed.
type Facts = BTreeSet<String>;

impl Plan {
    fn read() -> Self {
        let plan = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../docs/product/observability-plan.md"
        ))
        .expect("the plan can be read");
        Self {
            spans: table(&plan, "Spans"),
            metrics: table(&plan, "Metrics"),
            attributes: table(&plan, "Attributes"),
            resource: table(&plan, "Resource attributes"),
        }
    }

    /// What the tables promise.
    fn promises(&self) -> Facts {
        let mut facts = Facts::new();
        for (name, (kind, attributes)) in &self.spans {
            tell(&mut facts, &format!("span `{name}`"), kind, attributes);
        }
        for (name, (kind, attributes)) in &self.metrics {
            tell(&mut facts, &format!("metric `{name}`"), kind, attributes);
        }
        for (key, (holds, values)) in &self.attributes {
            let kind = if holds.contains(NUMBER) { NUMBER } else { TEXT };
            self.tell_attribute(&mut facts, key, kind, values);
        }
        facts
    }

    /// What was exported, as [`promises`](Self::promises) would say it.
    fn facts_of(&self, spans: &[SpanData], metrics: &[ResourceMetrics]) -> Facts {
        let mut facts = Facts::new();
        let mut attributes: BTreeMap<(String, &str), BTreeSet<String>> = BTreeMap::new();
        let mut export = |signal: String, kind: String, recorded: Vec<Recorded>| {
            let keys = recorded.iter().map(|one| one.key.clone()).collect();
            tell(&mut facts, &signal, &kind, &keys);
            for Recorded { key, kind, value } in recorded {
                attributes.entry((key, kind)).or_default().insert(value);
            }
        };
        for span in spans {
            let recorded = read(span.attributes.iter());
            // A span that no row names goes by the name it has.
            let name = self
                .spans
                .keys()
                .find(|name| filled(name, &recorded).as_deref() == Some(&*span.name))
                .map_or(&*span.name, String::as_str);
            let kind = format!("{:?}", span.span_kind).to_lowercase();
            export(format!("span `{name}`"), kind, recorded);
        }
        for metric in metrics
            .iter()
            .flat_map(ResourceMetrics::scope_metrics)
            .flat_map(|scope| scope.metrics())
        {
            let (instrument, recorded) = match metric.data() {
                AggregatedMetrics::F64(data) => measured(data),
                AggregatedMetrics::I64(data) => measured(data),
                AggregatedMetrics::U64(data) => measured(data),
            };
            let kind = format!("{instrument}, `{}`", metric.unit());
            export(format!("metric `{}`", metric.name()), kind, recorded);
        }
        for ((key, kind), values) in &attributes {
            self.tell_attribute(&mut facts, key, kind, values);
        }
        facts
    }

    /// Adds to `facts` that there is an attribute `key` of the type `kind`
    /// and, where the plan lists its values, that it takes `values`.
    fn tell_attribute(&self, facts: &mut Facts, key: &str, kind: &str, values: &BTreeSet<String>) {
        facts.insert(format!("attribute `{key}`: {kind}"));
        if self
            .attributes
            .get(key)
            .is_some_and(|(_, listed)| !listed.is_empty())
        {
            facts.extend(values.iter().map(|value| format!("`{key}` is `{value}`")));
        }
    }
}

/// Adds to `facts` that `signal` is of `kind`, and has `attributes`.
fn tell(facts: &mut Facts, signal: &str, kind: &str, attributes: &BTreeSet<String>) {
    facts.insert(format!("{signal}: {kind}"));
    facts.extend(attributes.iter().map(|key| format!("{signal} has `{key}`")));
}

/// The table under `heading` in the plan.
fn table(plan: &str, heading: &str) -> Table {
    let (_, section) = plan
        .split_once(&format!("\n#### {heading}\n"))
        .unwrap_or_else(|| panic!("the plan has no table of {heading}"));
    let rows = section
        .lines()
        .skip_while(|line| !line.starts_with('|'))
        .take_while(|line| line.starts_with('|'))
        .skip(2);
    let mut table = Table::new();
    for row in rows {
        let cells: Vec<&str> = row.split('|').map(str::trim).collect();
        let name = code(cells[1]).next().expect("a name");
        let rest = (cells[2].to_owned(), code(cells[3]).collect());
        let twice = table.insert(name.clone(), rest).is_some();
        assert!(!twice, "the table of {heading} has two rows for `{name}`");
    }
    table
}

/// What `cell` writes as code: `a` and `b`, in "`a`, `b`".
fn code(cell: &str) -> impl Iterator<Item = String> {
    cell.split('`').skip(1).step_by(2).map(str::to_owned)
}

/// `name`, such as `job {job.kind}`, with the value of each attribute in
/// its place; `None` if one of them is not in `attributes`.
fn filled(name: &str, attributes: &[Recorded]) -> Option<String> {
    let mut parts = name.split('{');
    let mut filled = parts.next()?.to_owned();
    for part in parts {
        let (key, rest) = part.split_once('}')?;
        filled += &attributes.iter().find(|one| one.key == key)?.value;
        filled += rest;
    }
    Some(filled)
}

/// What `data` was measured with, and the attributes of all its points.
fn measured<T>(data: &MetricData<T>) -> (&'static str, Vec<Recorded>) {
    match data {
        MetricData::Histogram(histogram) => (
            "histogram",
            read(histogram.data_points().flat_map(|point| point.attributes())),
        ),
        MetricData::Sum(sum) => (
            if sum.is_monotonic() {
                "counter"
            } else {
                "up-down counter"
            },
            read(sum.data_points().flat_map(|point| point.attributes())),
        ),
        MetricData::Gauge(gauge) => (
            "gauge",
            read(gauge.data_points().flat_map(|point| point.attributes())),
        ),
        _ => ("instrument that this test does not know", Vec::new()),
    }
}

fn read<'a>(attributes: impl Iterator<Item = &'a KeyValue>) -> Vec<Recorded> {
    attributes
        .map(|attribute| Recorded {
            key: attribute.key.to_string(),
            kind: match attribute.value {
                Value::String(_) => TEXT,
                Value::I64(_) => NUMBER,
                _ => "a type that this test does not know",
            },
            value: attribute.value.to_string(),
        })
        .collect()
}
