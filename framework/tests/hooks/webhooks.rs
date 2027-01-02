//! The webhooks that a module takes from other systems (ADR 0227): a shop
//! hears of its parcels from five of them. Each request here is as its
//! sender makes it, and goes to the route that Bento has for them all. The
//! module writes no route, no use case and no policy.

use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use axum::{
    body::Body,
    http::{Method, StatusCode},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use framework::{Host, Manifest, Module, NoFields, Off, OffModules, Parts, Program, RouteLimit};
use http_body_util::Channel;
use kernel::{
    AppError, Clock, Feature, Job, JobHandler, JobKind, NewJob, SystemClock, TimeDelta,
    testing::webhook_headers,
    webhooks::{Check, Delivery, IncomingWebhook, UNREADABLE},
};
use serde::Deserialize;
use serde_json::{Value, json};
use utoipa_axum::router::OpenApiRouter;
use uuid::Uuid;

use crate::app::{Answer, Running, User, a_program, start, start_on, try_start, try_start_without};

/// Reads a parcel from the system that has news of it.
const REFRESH: JobKind = JobKind::new("parcels:Refresh");

/// One sender of each kind that Bento knows.
const WEBHOOKS: &[IncomingWebhook] = &[CARRIER, FORGE, BANK, CHAT, GITLAB];

const CARRIER: IncomingWebhook = IncomingWebhook::new(
    Feature::new("parcels:CarrierNews", "Hears from the carrier."),
    Check::StandardWebhooks,
    news,
);
const FORGE: IncomingWebhook = IncomingWebhook::new(
    Feature::new("parcels:ForgeNews", "Hears from GitHub."),
    Check::GitHub,
    news,
);
const BANK: IncomingWebhook = IncomingWebhook::new(
    Feature::new("parcels:BankNews", "Hears from Stripe."),
    Check::Stripe,
    news,
);
const CHAT: IncomingWebhook = IncomingWebhook::new(
    Feature::new("parcels:ChatNews", "Hears from Slack."),
    Check::Slack,
    news,
);
/// Whose requests may be large.
const GITLAB: IncomingWebhook = IncomingWebhook::new(
    Feature::new("parcels:GitLabNews", "Hears from GitLab, in its older way."),
    Check::GITLAB_TOKEN,
    news,
)
.with_max_body(IncomingWebhook::MOST_MAX_BODY);

/// What a parcel's sender says of it.
#[derive(Deserialize)]
struct News<'r> {
    event: &'r str,
    parcel: u32,
}

/// The job to queue for what a sender says, or none.
fn news(delivery: &Delivery<'_>) -> Result<Option<NewJob>, AppError> {
    let news: News<'_> = delivery.json()?;
    match news.event {
        "delivered" => NewJob::new(REFRESH, &news.parcel).map(Some),
        _ => Ok(None),
    }
}

/// The module that keeps parcels: the refreshed ones, here.
#[derive(Default)]
struct Parcels(Arc<Refreshed>);

#[derive(Default)]
struct Refreshed(Mutex<Vec<u32>>);

impl Refreshed {
    /// Which parcels were refreshed since this was last asked.
    fn take(&self) -> Vec<u32> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

/// Dies of the parcel 13, until an admin has looked at it.
#[async_trait]
impl JobHandler for Refreshed {
    async fn handle(&self, job: &Job) -> Result<(), AppError> {
        let parcel = job.payload()?;
        if parcel == 13 {
            return Err(AppError::validation("parcels.lost", "it is lost"));
        }
        let mut refreshed = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        refreshed.push(parcel);
        Ok(())
    }
}

impl Module for Parcels {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        Manifest::new("parcels")
            .jobs(&[REFRESH])
            .incoming_webhooks(WEBHOOKS)
    }

    async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
        let handler = self.0.clone() as Arc<dyn JobHandler>;
        let parts = Parts::new(OpenApiRouter::new(), NoFields(), NoFields());
        Ok(parts.job_handlers([(REFRESH, handler)]))
    }
}

/// The setting that holds the secrets of `webhook`.
fn setting(webhook: &IncomingWebhook) -> &'static str {
    match webhook.name() {
        "parcels:CarrierNews" => "PARCELS_CARRIER_NEWS_WEBHOOK_SECRETS",
        "parcels:ForgeNews" => "PARCELS_FORGE_NEWS_WEBHOOK_SECRETS",
        "parcels:BankNews" => "PARCELS_BANK_NEWS_WEBHOOK_SECRETS",
        "parcels:ChatNews" => "PARCELS_CHAT_NEWS_WEBHOOK_SECRETS",
        _ => "PARCELS_GIT_LAB_NEWS_WEBHOOK_SECRETS",
    }
}

/// A new secret, as the sender of `webhook` writes it. None is in the code.
fn a_secret(webhook: &IncomingWebhook) -> String {
    let text = Uuid::now_v7().simple().to_string();
    match webhook.check() {
        Check::StandardWebhooks => format!("whsec_{}", STANDARD.encode(text)),
        _ => text,
    }
}

fn delivered(parcel: u32) -> String {
    json!({ "event": "delivered", "parcel": parcel, "id": "evt_1", "event_id": "Ev1" }).to_string()
}

/// The program, with a secret for each webhook.
struct Shop {
    app: Running,
    refreshed: Arc<Refreshed>,
    secrets: Vec<String>,
    admin: User,
}

impl Shop {
    /// With every webhook on.
    async fn open() -> Self {
        let shop = Self::closed().await;
        for webhook in WEBHOOKS {
            turn(&shop.app, &shop.admin, webhook, true).await;
        }
        shop
    }

    /// As it starts: every webhook is off.
    async fn closed() -> Self {
        let parcels = Parcels::default();
        let refreshed = parcels.0.clone();
        let secrets: Vec<String> = WEBHOOKS.iter().map(a_secret).collect();
        let app = with_secrets(&a_program().module(parcels).build(), &secrets).await;
        let admin = app.admin().await;
        Self {
            app,
            refreshed,
            secrets,
            admin,
        }
    }

    fn secret_of(&self, webhook: &IncomingWebhook) -> &str {
        let listed = WEBHOOKS.iter().zip(&self.secrets);
        let mut secrets = listed.filter(|(one, _)| one.name() == webhook.name());
        secrets.next().expect("a webhook of the module's").1
    }

    /// Sends what the sender of `webhook` would: `body`, signed now, as the
    /// delivery `name`.
    async fn deliver(&self, webhook: &IncomingWebhook, name: &str, body: &str) -> Answer {
        let secret = self.secret_of(webhook);
        deliver(&self.app, webhook, secret, name, body).await
    }

    /// Runs the jobs that are due, and returns the parcels that they
    /// refreshed.
    async fn run_jobs(&self) -> Vec<u32> {
        self.app.run_jobs().await;
        self.refreshed.take()
    }
}

async fn with_secrets(program: &Program, secrets: &[String]) -> Running {
    let set = WEBHOOKS.iter().zip(secrets);
    let set: Vec<(&str, &str)> = set
        .map(|(webhook, secret)| (setting(webhook), secret.as_str()))
        .collect();
    try_start(program, &set).await.expect("it starts")
}

/// Has `admin` turn `webhook` on, or off.
async fn turn(app: &Running, admin: &User, webhook: &IncomingWebhook, on: bool) {
    let feature = format!("/api/v1/features/{}", webhook.name());
    let rollout = Some(json!({ "everyone": on }));
    let set = app.send(Method::PUT, &feature, Some(admin), rollout).await;
    assert_eq!(set.status, StatusCode::OK, "{}", set.body);
}

fn route_of(webhook: &IncomingWebhook) -> String {
    format!("/api/v1/incoming-webhooks/{}", webhook.name())
}

async fn deliver(
    app: &Running,
    webhook: &IncomingWebhook,
    secret: &str,
    name: &str,
    body: &str,
) -> Answer {
    let now = SystemClock.now();
    let headers = webhook_headers(webhook.check(), secret, name, now, body);
    send(app, webhook, &headers, Body::from(body.to_owned())).await
}

async fn send(
    app: &Running,
    webhook: &IncomingWebhook,
    headers: &[(&'static str, String)],
    body: Body,
) -> Answer {
    app.send_raw(Method::POST, &route_of(webhook), headers, body)
        .await
}

/// What a webhook says became of a request that it took.
fn taken(answer: &Answer) -> (StatusCode, &Value) {
    (answer.status, &answer.body["outcome"])
}

fn refused(answer: &Answer) -> (StatusCode, &Value) {
    (answer.status, &answer.body["code"])
}

#[tokio::test]
async fn what_a_sender_signs_queues_its_job_once_whichever_way_it_signs() {
    let shop = Shop::open().await;
    for (webhook, parcel) in WEBHOOKS.iter().zip(1..) {
        let name = webhook.name();
        let body = delivered(parcel);

        let first = shop.deliver(webhook, "msg_1", &body).await;
        let waiting = shop.deliver(webhook, "msg_1", &body).await;
        let refreshed = shop.run_jobs().await;
        let done = shop.deliver(webhook, "msg_1", &body).await;

        // Slack would show a text to whoever gave the command.
        let says = |outcome: &str| match webhook.check() {
            Check::Slack => json!(""),
            _ => json!({ "outcome": outcome }),
        };
        assert_eq!(refreshed, [parcel], "{name}");
        assert!(shop.run_jobs().await.is_empty(), "{name}");
        for (answer, outcome) in [
            (first, "accepted"),
            (waiting, "repeated"),
            (done, "repeated"),
        ] {
            assert_eq!(answer.status, StatusCode::OK, "{name}");
            assert_eq!(answer.body, says(outcome), "{name}");
        }
    }
}

/// As when a parcel is delivered, sent back, and delivered again.
#[tokio::test]
async fn two_pieces_of_news_from_github_with_the_same_text_queue_two_jobs() {
    let shop = Shop::open().await;
    let body = delivered(7);

    for (id, outcome) in [("a", "accepted"), ("b", "accepted"), ("a", "repeated")] {
        let answer = shop.deliver(&FORGE, id, &body).await;

        assert_eq!(taken(&answer), (StatusCode::OK, &json!(outcome)), "{id}");
    }
    assert_eq!(shop.run_jobs().await, [7, 7]);
}

#[tokio::test]
async fn news_that_the_module_does_not_need_queues_nothing() {
    let shop = Shop::open().await;

    let scanned = json!({ "event": "scanned", "parcel": 7 }).to_string();
    let answer = shop.deliver(&CARRIER, "msg_1", &scanned).await;

    assert_eq!(taken(&answer), (StatusCode::OK, &json!("ignored")));
    assert!(shop.run_jobs().await.is_empty());
}

/// Each answer is the same, whatever keeps the webhook shut.
#[tokio::test]
async fn a_webhook_is_there_only_while_it_is_on_and_has_a_secret() {
    let shop = Shop::closed().await;
    let body = delivered(7);

    let off = shop.deliver(&CARRIER, "msg_1", &body).await;
    turn(&shop.app, &shop.admin, &CARRIER, true).await;
    let on = shop.deliver(&CARRIER, "msg_1", &body).await;
    let told = shop.app.get("/api/v1/features/enabled", None).await;
    turn(&shop.app, &shop.admin, &CARRIER, false).await;
    let off_again = shop.deliver(&CARRIER, "msg_2", &body).await;

    assert_eq!(taken(&on), (StatusCode::OK, &json!("accepted")));
    assert_eq!(shop.run_jobs().await, [7], "of the one while it was on");
    assert_eq!((told.status, told.body), (StatusCode::OK, json!([])));

    let program = a_program().module(Parcels::default()).build();
    let app = start(&program).await;
    let admin = app.admin().await;
    turn(&app, &admin, &CARRIER, true).await;
    let secret = a_secret(&CARRIER);
    let without = deliver(&app, &CARRIER, &secret, "msg_1", &body).await;
    let nowhere = "/api/v1/incoming-webhooks/parcels:Other";
    let unknown = app
        .send_raw(Method::POST, nowhere, &[], Body::from(body))
        .await;

    for answer in [off, off_again, without, unknown] {
        let not_found = (StatusCode::NOT_FOUND, &json!("feature.unavailable"));
        assert_eq!(refused(&answer), not_found);
        assert_eq!(answer.body["detail"], "this feature is not available");
    }
}

#[tokio::test]
async fn what_the_sender_did_not_sign_is_refused_and_not_told_why() {
    let shop = Shop::open().await;
    for webhook in WEBHOOKS {
        let (now, body) = (SystemClock.now(), delivered(7));
        let signed =
            |secret: &str, at| webhook_headers(webhook.check(), secret, "msg_1", at, &body);
        let secret = shop.secret_of(webhook);
        let mut wrong = vec![
            (
                signed(&a_secret(webhook), now),
                body.clone(),
                "another secret",
            ),
            (Vec::new(), body.clone(), "no header"),
        ];
        let signs_the_text = !matches!(webhook.check(), Check::SecretIn { .. });
        if signs_the_text {
            let other = delivered(8);
            wrong.push((signed(secret, now), other, "another text"));
        }
        if signs_the_text && !matches!(webhook.check(), Check::GitHub) {
            for minutes in [-6, 6] {
                let at = now + TimeDelta::minutes(minutes);
                wrong.push((signed(secret, at), body.clone(), "another time"));
            }
        }
        for (headers, body, why) in wrong {
            let answer = send(&shop.app, webhook, &headers, Body::from(body)).await;

            let expected = (StatusCode::UNAUTHORIZED, &json!("jobs.webhook_refused"));
            assert_eq!(refused(&answer), expected, "{}: {why}", webhook.name());
            let detail = answer.body["detail"].as_str().expect("a text");
            assert!(detail.ends_with("the server's log says why"), "{detail}");
        }
    }
    assert!(shop.run_jobs().await.is_empty());
}

#[tokio::test]
async fn what_the_module_cannot_read_is_refused_and_not_quoted() {
    let shop = Shop::open().await;

    let body = json!({ "event": "delivered", "parcel": "ada@example.com" }).to_string();
    let answer = shop.deliver(&CARRIER, "msg_1", &body).await;

    let unreadable = (StatusCode::UNPROCESSABLE_ENTITY, &json!(UNREADABLE));
    assert_eq!(refused(&answer), unreadable);
    let detail = answer.body["detail"].as_str().expect("a text");
    assert!(detail.contains("line 1, column 47"), "{detail}");
    assert!(!detail.contains("ada"), "{detail}");
}

/// An admin may have put right what it died of, and had the sender send it
/// again.
#[tokio::test]
async fn a_delivery_whose_job_died_queues_one_again() {
    let shop = Shop::open().await;
    let body = delivered(13);
    shop.deliver(&CARRIER, "msg_1", &body).await;
    assert!(shop.run_jobs().await.is_empty(), "it is lost, so it died");

    let again = shop.deliver(&CARRIER, "msg_1", &body).await;

    assert_eq!(taken(&again), (StatusCode::OK, &json!("accepted")));
    let dead = "/api/v1/jobs/dead";
    shop.run_jobs().await;
    let dead = shop.app.get(dead, Some(&shop.admin)).await;
    assert_eq!(dead.body["items"].as_array().map(Vec::len), Some(2));
}

#[tokio::test]
async fn a_delivery_is_forgotten_once_its_days_have_passed() {
    let shop = Shop::open().await;
    let body = delivered(7);
    shop.deliver(&FORGE, "a", &body).await;
    shop.run_jobs().await;

    shop.app.advance(TimeDelta::days(7) - TimeDelta::minutes(1));
    let within = shop.deliver(&FORGE, "a", &body).await;
    shop.app.advance(TimeDelta::minutes(2));
    let after = shop.deliver(&FORGE, "a", &body).await;

    assert_eq!(taken(&within), (StatusCode::OK, &json!("repeated")));
    assert_eq!(taken(&after), (StatusCode::OK, &json!("accepted")));
    assert_eq!(shop.run_jobs().await, [7]);
    assert_eq!(shop.app.sweep().await.unique_keys, 0, "it is remembered");
    shop.app.advance(TimeDelta::days(8) + TimeDelta::minutes(1));
    // What the sweep queued is unique too, and has run by then.
    shop.run_jobs().await;
    assert_eq!(shop.app.sweep().await.unique_keys, 1, "nothing keeps it");
}

/// The one that the sender still uses, and the one that it changes to.
#[tokio::test]
async fn while_two_secrets_are_set_either_counts_and_then_the_one_that_is_left() {
    let (old, new) = (a_secret(&CARRIER), a_secret(&CARRIER));
    let both = format!("{old}, {new}");
    for (set, old_counts) in [(both, true), (new.clone(), false)] {
        let program = a_program().module(Parcels::default()).build();
        let app = try_start(&program, &[(setting(&CARRIER), &set)]).await;
        let app = app.expect("it starts");
        let admin = app.admin().await;
        turn(&app, &admin, &CARRIER, true).await;

        let with_old = deliver(&app, &CARRIER, &old, "msg_1", &delivered(1)).await;
        let with_new = deliver(&app, &CARRIER, &new, "msg_2", &delivered(2)).await;

        let expected = match old_counts {
            true => StatusCode::OK,
            false => StatusCode::UNAUTHORIZED,
        };
        assert_eq!(with_old.status, expected, "{}", with_old.body);
        assert_eq!(with_new.status, StatusCode::OK, "{}", with_new.body);
    }
}

#[tokio::test]
async fn a_secret_that_cannot_be_one_stops_the_start_and_is_never_shown() {
    let program = a_program().module(Parcels::default()).build();
    let good = a_secret(&CARRIER);
    let (first, _) = good.split_at(23);
    let (encoded, _) = good.split_at(30);
    let no_prefix = good.replace("whsec_", "sk_");
    for (webhook, set, why) in [
        (
            &FORGE,
            first.to_owned(),
            "number 1 on the list cannot be one: a secret has 24",
        ),
        (&CARRIER, encoded.to_owned(), "a secret has 24"),
        (&CARRIER, no_prefix, "begins with whsec_"),
        (&CARRIER, format!("{good},{good}!"), "number 2 on the list"),
        (
            &CARRIER,
            format!("{good},{good},{good}"),
            "it holds 3 secrets",
        ),
    ] {
        let variable = setting(webhook);

        let started = try_start(&program, &[(variable, &set)]).await;

        let said = format!("{:#}", started.err().expect("it does not start"));
        assert!(said.contains(variable) && said.contains(why), "{said}");
        for secret in set.split(',') {
            assert!(!said.contains(secret), "{said}");
        }
    }
    // Nor does a module that is off need its secrets, or take anything.
    let off = OffModules::default().and("parcels", Off::NeverRan);
    let started = try_start_without(&program, off, &[(setting(&FORGE), first)]).await;
    let app = started.expect("it starts");
    let answer = deliver(&app, &CARRIER, &good, "msg_1", &delivered(7)).await;
    let not_found = (StatusCode::NOT_FOUND, &json!("feature.unavailable"));
    assert_eq!(refused(&answer), not_found);
}

/// The sender's own addresses, for who wants more than a secret.
#[tokio::test]
async fn a_policy_may_let_only_some_addresses_send() {
    let shop = Shop::open().await;
    let policy = json!({ "document": { "Statement": {
        "Effect": "Allow",
        "Action": "jobs:ReceiveWebhook",
        "Resource": "urn:bento::jobs:incoming-webhook/parcels:CarrierNews",
        "Condition": { "IpAddress": { "request:SourceIp": "192.0.2.0/24" } },
    } } });
    let anonymous = "/api/v1/roles/anonymous/policies";
    for (method, uri, body) in [
        (Method::PUT, "/api/v1/policies/Carrier", Some(policy)),
        (Method::PUT, &format!("{anonymous}/Carrier"), None),
        (
            Method::DELETE,
            &format!("{anonymous}/JobsReceiveWebhooks"),
            None,
        ),
    ] {
        let done = shop.app.send(method, uri, Some(&shop.admin), body).await;
        assert!(done.status.is_success(), "{uri}: {}", done.body);
    }
    let from = |address: &str, parcel| {
        let (secret, body) = (shop.secret_of(&CARRIER), delivered(parcel));
        let now = SystemClock.now();
        let name = format!("msg_{parcel}");
        let mut headers = webhook_headers(CARRIER.check(), secret, &name, now, &body);
        headers.push(("x-forwarded-for", address.to_owned()));
        let app = &shop.app;
        async move { send(app, &CARRIER, &headers, Body::from(body)).await }
    };

    let its_own = from("192.0.2.7", 1).await;
    let another = from("198.51.100.7", 2).await;

    assert_eq!(taken(&its_own), (StatusCode::OK, &json!("accepted")));
    assert_eq!(
        refused(&another),
        (StatusCode::UNAUTHORIZED, &json!("authentication.required"))
    );
    assert_eq!(shop.run_jobs().await, [1]);
}

#[tokio::test]
async fn a_request_over_the_limit_is_refused() {
    let shop = Shop::open().await;
    let large = |bytes: usize| {
        let news = json!({ "event": "delivered", "parcel": 7, "padding": "" }).to_string();
        let padding = "x".repeat(bytes - news.len());
        news.replace(r#""padding":"""#, &format!(r#""padding":"{padding}""#))
    };
    for (webhook, limit) in [(&CARRIER, 64 * 1024), (&GITLAB, 1024 * 1024)] {
        let just = shop.deliver(webhook, "msg_1", &large(limit)).await;
        let over = shop.deliver(webhook, "msg_2", &large(limit + 1)).await;

        assert_eq!(taken(&just), (StatusCode::OK, &json!("accepted")));
        let too_large = (StatusCode::PAYLOAD_TOO_LARGE, &json!("request.too_large"));
        assert_eq!(refused(&over), too_large);
    }
}

/// A request whose rest never comes. Its sender keeps it open for as long as
/// it holds the first of the two.
fn never_ends() -> (http_body_util::channel::Sender<axum::body::Bytes>, Body) {
    let (sender, body) = Channel::<axum::body::Bytes>::new(1);
    (sender, Body::new(body))
}

#[tokio::test]
async fn a_wrong_secret_in_a_header_is_refused_before_the_rest_is_read() {
    let shop = Shop::open().await;
    let (_open, body) = never_ends();
    let now = SystemClock.now();
    let headers = webhook_headers(GITLAB.check(), &a_secret(&GITLAB), "msg_1", now, "");

    let answer = send(&shop.app, &GITLAB, &headers, body).await;

    let expected = (StatusCode::UNAUTHORIZED, &json!("jobs.webhook_refused"));
    assert_eq!(refused(&answer), expected);
}

/// So that whoever has no secret cannot have the server keep what it reads
/// in memory without end.
#[tokio::test]
async fn one_caller_may_send_only_so_many_large_requests_at_once() {
    let shop = Arc::new(Shop::open().await);
    let now = SystemClock.now();
    let body = delivered(7);
    let secret = shop.secret_of(&GITLAB);
    let headers = webhook_headers(GITLAB.check(), secret, "msg_1", now, &body);
    let mut open = Vec::new();
    for _ in 0..4 {
        let (sender, body) = never_ends();
        let (shop, headers) = (shop.clone(), headers.clone());
        let sends = async move { send(&shop.app, &GITLAB, &headers, body).await };
        open.push((sender, tokio::spawn(sends)));
        tokio::task::yield_now().await;
    }

    let (_open, one_more) = never_ends();
    let one_more = send(&shop.app, &GITLAB, &headers, one_more).await;
    let (_open, without) = never_ends();
    let wrong = webhook_headers(GITLAB.check(), &a_secret(&GITLAB), "msg_1", now, "");
    let without = send(&shop.app, &GITLAB, &wrong, without).await;
    let small = shop.deliver(&CARRIER, "msg_2", &body).await;

    assert_eq!(
        refused(&one_more),
        (
            StatusCode::TOO_MANY_REQUESTS,
            &json!("jobs.too_many_large_webhooks")
        )
    );
    assert!(one_more.headers.contains_key("retry-after"));
    // Whoever does not have the secret waits for no place, and takes none.
    let expected = (StatusCode::UNAUTHORIZED, &json!("jobs.webhook_refused"));
    assert_eq!(refused(&without), expected);
    assert_eq!(taken(&small), (StatusCode::OK, &json!("accepted")));
    for (sender, sends) in open {
        sends.abort();
        drop(sender);
    }
}

#[tokio::test]
async fn a_webhooks_requests_may_have_a_limit_of_their_own() {
    let limit = RouteLimit {
        method: Method::POST,
        route: "/api/v1/incoming-webhooks/{name}",
        per_principal: 1,
        per_address: 1,
        window: std::time::Duration::from_secs(60),
    };
    let program = a_program().module(Parcels::default());
    let app = start(&program.route_limits([limit]).build()).await;
    let headers = [("x-forwarded-for", "192.0.2.7".to_owned())];

    let first = send(&app, &CARRIER, &headers, Body::empty()).await;
    let second = send(&app, &CARRIER, &headers, Body::empty()).await;

    assert_eq!(first.status, StatusCode::NOT_FOUND);
    assert_eq!(second.status, StatusCode::TOO_MANY_REQUESTS);
}

/// A module whose manifest is what this makes of the one of `parcels`.
struct Declaring(fn(Manifest) -> Manifest);

impl Module for Declaring {
    type Query = NoFields;
    type Mutation = NoFields;

    fn manifest(&self) -> Manifest {
        self.0(Manifest::new("parcels"))
    }

    async fn build(&self, _: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
        Ok(Parts::new(OpenApiRouter::new(), NoFields(), NoFields()))
    }
}

#[tokio::test]
async fn a_webhook_that_cannot_be_declared_stops_the_start() {
    const CARRIERS: Feature = CARRIER.feature();
    const ANOTHERS: IncomingWebhook = IncomingWebhook::new(
        Feature::new("billing:PaymentNews", "Hears of payments."),
        Check::Stripe,
        news,
    );
    const NEARLY_THE_SAME: IncomingWebhook = IncomingWebhook::new(
        Feature::new("parcels:CARRIERNews", "Hears from the carrier."),
        Check::Stripe,
        news,
    );
    for (declares, why) in [
        (
            Declaring(|parcels| parcels.incoming_webhooks(&[ANOTHERS])),
            "the parcels module takes the webhook billing:PaymentNews, whose name is not its own: ",
        ),
        (
            Declaring(|parcels| parcels.incoming_webhooks(&[CARRIER]).features(&[CARRIERS])),
            "the parcels module has parcels:CarrierNews among its features and its webhooks: ",
        ),
        (
            Declaring(|parcels| parcels.incoming_webhooks(&[CARRIER, NEARLY_THE_SAME])),
            "the webhooks parcels:CarrierNews and parcels:CARRIERNews would both have their \
             secrets in PARCELS_CARRIER_NEWS_WEBHOOK_SECRETS: ",
        ),
        (
            Declaring(|parcels| parcels.incoming_webhooks(&[CARRIER, CARRIER])),
            "the webhook parcels:CarrierNews is declared twice",
        ),
    ] {
        let started = try_start(&a_program().module(declares).build(), &[]).await;
        let said = format!("{:#}", started.err().expect("it does not start"));
        assert!(said.starts_with(why), "{said}");
    }
}

/// Everything else that the API has is in the document and so is this.
#[tokio::test]
async fn the_route_is_in_the_document_whether_or_not_a_module_declares_a_webhook() {
    for program in [
        a_program().build(),
        a_program().module(Parcels::default()).build(),
    ] {
        let app = start(&program).await;
        let document = app.get("/api/openapi.json", None).await.body;
        let route = &document["paths"]["/api/v1/incoming-webhooks/{name}"]["post"];
        assert!(route.is_object(), "{document}");
    }
}

// The tests are in a module named after the integration whose service
// they need, which CI selects them by (xtask/src/integrations.rs).
mod postgres {
    use platform::testing::is_readable_in;
    use sqlx::PgPool;

    use super::*;

    /// A sender that got no answer in time sends again, and a load balancer
    /// gives the two to two servers. Of what was sent, the database keeps the
    /// job.
    #[sqlx::test]
    #[ignore = "needs DATABASE_URL; run with --include-ignored"]
    async fn two_servers_that_get_a_delivery_at_once_queue_its_job_once(pool: PgPool) {
        const PARCELS: std::ops::Range<u32> = 100..120;
        let secret = a_secret(&CARRIER);
        let mut servers = Vec::new();
        for _ in 0..2 {
            let parcels = Parcels::default();
            let refreshed = parcels.0.clone();
            let program = a_program().module(parcels).build();
            let app = start_on(&pool, &program, &[(setting(&CARRIER), &secret)]).await;
            servers.push((app.expect("it starts"), refreshed));
        }
        let [(one, by_one), (other, by_other)] = &servers[..] else {
            unreachable!("there are two");
        };
        turn(one, &one.admin().await, &CARRIER, true).await;

        for parcel in PARCELS {
            let name = format!("msg_of_{parcel}");
            let body = json!({ "event": "delivered", "parcel": parcel, "to": "Grace Hopper" });
            let body = body.to_string();
            let (first, second) = tokio::join!(
                deliver(one, &CARRIER, &secret, &name, &body),
                deliver(other, &CARRIER, &secret, &name, &body),
            );
            let outcomes = [&first, &second].map(|answer| answer.body["outcome"].as_str());
            let once = [
                [Some("accepted"), Some("repeated")],
                [Some("repeated"), Some("accepted")],
            ];
            assert!(once.contains(&outcomes), "{} {}", first.body, second.body);
        }

        let tables: Vec<String> = sqlx::query_scalar(
            "SELECT format('%I.%I', schemaname, tablename) FROM pg_tables \
             WHERE schemaname NOT IN ('pg_catalog', 'information_schema')",
        )
        .fetch_all(&pool)
        .await
        .expect("the tables");
        for table in tables.into_iter().map(String::leak) {
            let (_, encoded) = secret.split_once('_').expect("whsec_");
            for (text, what) in [
                ("Grace Hopper", "the text of a request"),
                ("msg_of_", "the id of a delivery"),
                (encoded, "a secret"),
            ] {
                assert!(!is_readable_in(&pool, table, text).await, "{what}: {table}");
            }
        }
        one.run_jobs().await;
        other.run_jobs().await;
        let mut refreshed = [by_one.take(), by_other.take()].concat();
        refreshed.sort_unstable();
        assert_eq!(refreshed, PARCELS.collect::<Vec<_>>());
    }
}
