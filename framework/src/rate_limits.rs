//! Limits on requests to the API (ADR 0084): how many requests one caller
//! may make in a window, over REST and `POST /graphql` alike. A signed-in
//! user or service account counts by its id, an anonymous caller by its
//! address. They are counted where the identity module counts its attempts
//! (ADR 0038), by the same `AttemptLimiter`, under keyed hashes of their
//! own: the store holds no id and no address.
//!
//! By default nothing is limited: `APP_RATE_LIMIT_PER_PRINCIPAL` and
//! `APP_RATE_LIMIT_PER_ADDRESS` set the default for every route, and a
//! route may declare limits of its own in code (`app::route_limits`).

use std::{
    error::Error as _,
    fmt::Write as _,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use anyhow::Context;
use axum::{
    Json,
    extract::{MatchedPath, Request, State},
    http::{HeaderName, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use identity_api::TOKEN_PATH;
use identity_domain::{Attempt, AttemptFlow, AttemptKeys, AttemptLimit, AttemptLimiter, Limit};
use identity_infrastructure::{
    InMemoryAttemptLimiter, RedisAttemptLimiter, RememberingAttemptLimiter,
};
use kernel::{Actor, AppError, TimeDelta};
use platform::{
    cache::{RedisCache, Unchecked},
    config::RequestLimitsConfig,
};
use web::{ApiError, Unlogged, graphql_error, problem, retry_after_secs};

/// The code of a request refused past a limit on requests. Once shipped,
/// it never changes.
pub const TOO_MANY_REQUESTS: &str = "request.too_many_requests";

/// The bucket that every route without limits of its own counts in.
pub const DEFAULT_BUCKET: &str = "default";

/// The longest a window may be: a day, as for the limits on attempts. A
/// caller past a limit waits until the window ends.
const MAX_WINDOW: TimeDelta = TimeDelta::days(1);

/// The keys that requests are counted under on the identity module's cache
/// server, `server:requests:<hex>`: apart from the attempts',
/// `identity:attempts:<hex>`.
const KEY_PREFIX: &str = "server:requests";

/// The most callers of each kind held at once in this process's memory, in
/// about 15 MB: a flood from ever new addresses must not take all there is.
/// They are the callers it counts, and past that many, every count of that
/// kind starts again ([`InMemoryAttemptLimiter::holding_at_most`]); or, with
/// a cache server, those that it refused, and past that many, it is asked
/// about each again ([`RememberingAttemptLimiter`]). As many attempts at
/// signing in and the like are counted here beside the database, without one
/// ([`attempt_limiter`](crate::attempts::attempt_limiter)).
pub(crate) const MOST_IN_MEMORY: usize = 200_000;

/// How often a bucket's refusals are logged, at most, and requests that no
/// limit can count, and those that fail because the store cannot count
/// them. The caller decides how often there is one, so it must not decide
/// how much is logged: `http.server.request.duration` counts every 429 and
/// every 500.
pub(crate) const LOG_EVERY: Duration = Duration::from_secs(5);

/// The draft standard's headers, as its version 12 writes them
/// (draft-ietf-httpapi-ratelimit-headers-12): the limit that refused the
/// request, and what is left of it. A later version may change them, so
/// clients go by `Retry-After`, as the draft tells them to.
const RATE_LIMIT_POLICY: HeaderName = HeaderName::from_static("ratelimit-policy");
const RATE_LIMIT: HeaderName = HeaderName::from_static("ratelimit");

/// The media type of every answer that GraphQL makes here. A client may
/// read an answer that is not a 2xx as GraphQL's by this type alone: with
/// `application/json`, it could be some proxy's.
pub(crate) const GRAPHQL_RESPONSE: HeaderValue =
    HeaderValue::from_static("application/graphql-response+json");

/// A route's own limits, declared in code beside the routes
/// (`app::route_limits`). Its requests count in a bucket of their own,
/// named after the route, against these limits, in place of the default:
/// tighter, looser, or none at all when neither is set. Limits for `GET`
/// hold `HEAD` requests to the route too, which run its `GET` handler,
/// unless `HEAD` has limits of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteLimit {
    /// The route's method.
    pub method: Method,
    /// The route as the router declares it, parameters and all:
    /// `/api/v1/files/{id}`.
    pub route: &'static str,
    /// Requests by one signed-in user or service account in a window:
    /// `0` counts none.
    pub per_principal: u32,
    /// Requests by anonymous callers from one address in a window: `0`
    /// counts none.
    pub per_address: u32,
    /// A second to a day.
    pub window: Duration,
}

/// A bucket: its name, and the limits its requests are held to.
#[derive(Debug, Clone)]
struct Quota {
    /// `default`, or a route's own, `POST /api/v1/files`: it names the
    /// bucket in the `RateLimit` headers and in the logs.
    name: String,
    /// What names the bucket in its counts' keys: its name and its window,
    /// `default;w=60`. A count ends with the window it began in, so under
    /// the name alone, a window made shorter would release no caller before
    /// the old one ended, up to a day later. Under both, it starts counts
    /// of its own, as each setting of the window does.
    count: String,
    per_principal: Option<Limit>,
    per_address: Option<Limit>,
    /// When a refusal of its was last logged.
    logged: Arc<LastLogged>,
}

impl Quota {
    fn new(
        name: String,
        per_principal: u32,
        per_address: u32,
        window: Duration,
    ) -> anyhow::Result<Self> {
        let window = TimeDelta::from_std(window)
            .ok()
            .filter(|window| *window >= TimeDelta::seconds(1) && *window <= MAX_WINDOW)
            .with_context(|| {
                format!(
                    "the window of the limits on requests to {name} must be 1 to {} seconds: a \
                     caller past a limit waits until the window ends",
                    MAX_WINDOW.num_seconds()
                )
            })?;
        let limit = |max| std::num::NonZeroU32::new(max).map(|max| Limit { max, window });
        Ok(Self {
            count: format!("{name};w={}", window.num_seconds()),
            name,
            per_principal: limit(per_principal),
            per_address: limit(per_address),
            logged: Arc::default(),
        })
    }

    fn is_off(&self) -> bool {
        self.per_principal.is_none() && self.per_address.is_none()
    }
}

/// When an event was last logged, if it was: see [`LOG_EVERY`].
#[derive(Debug, Default)]
pub(crate) struct LastLogged(Mutex<Option<Instant>>);

impl LastLogged {
    /// Whether to log one that happens at `now`: unless one was logged less
    /// than [`LOG_EVERY`] before.
    pub(crate) fn is_due(&self, now: Instant) -> bool {
        let mut last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let due = last.is_none_or(|last| now.saturating_duration_since(last) >= LOG_EVERY);
        if due {
            *last = Some(now);
        }
        due
    }
}

/// Where requests are counted, apart for each kind of caller. Anyone can
/// send anonymous requests, as many as they like, so nothing that those do
/// to their counter may reach the signed-in callers.
#[derive(Clone)]
pub struct RequestCounters {
    /// Counts the requests of signed-in users and service accounts.
    pub principals: Arc<dyn AttemptLimiter>,
    /// Counts the requests of anonymous callers.
    pub addresses: Arc<dyn AttemptLimiter>,
}

impl RequestCounters {
    /// On the identity module's cache server, beside the attempts, which
    /// every instance shares. `principals` and `addresses` are two clients
    /// of it, each with a connection and a pause of its own
    /// (`Resources::cache_server_apart`): each counted request is a command
    /// there, and in a flood, every other command on the same connection
    /// would wait behind the flood's, or fail with them. So the counts
    /// hold up neither the list of revoked tokens, which each signed-in
    /// request asks, nor each other. And so that no one caller holds up the
    /// others of its kind, once that server has refused it, each process
    /// refuses it by itself until its window ends, and sends no command.
    pub fn on_the_cache_server(principals: RedisCache, addresses: RedisCache) -> Self {
        let counter = |server| {
            let counter = RedisAttemptLimiter::with_prefix(server, KEY_PREFIX);
            Arc::new(RememberingAttemptLimiter::new(counter, MOST_IN_MEMORY))
        };
        Self {
            principals: counter(principals),
            addresses: counter(addresses),
        }
    }

    /// In this process's memory, without a cache server or behind an
    /// identity provider: each kind of caller in a store of its own, which
    /// holds [`MOST_IN_MEMORY`] counts at most.
    pub fn in_memory() -> Self {
        Self::holding_at_most(MOST_IN_MEMORY)
    }

    fn holding_at_most(most: usize) -> Self {
        let counter = || Arc::new(InMemoryAttemptLimiter::holding_at_most(most));
        Self {
            principals: counter(),
            addresses: counter(),
        }
    }
}

/// How many requests a caller may make, by route, and where they are
/// counted. [`limit_requests`] holds each request to them.
#[derive(Clone)]
pub struct RequestLimits {
    counters: RequestCounters,
    keys: AttemptKeys,
    default: Quota,
    /// The routes with limits of their own, by method and route.
    routes: Vec<(Method, &'static str, Quota)>,
    /// When an anonymous request that a limit could not count, for want of
    /// an address, was last logged.
    without_address: Arc<LastLogged>,
    /// When a signed-in caller's request that the store failed to count was
    /// last logged, and an anonymous one's.
    principals_failed: Arc<LastLogged>,
    addresses_failed: Arc<LastLogged>,
}

/// What a request counts against, and who counts it.
struct Counted<'a> {
    counter: &'a dyn AttemptLimiter,
    against: AttemptLimit,
    /// Whom the counter counts, for the log.
    callers: &'static str,
    /// When a request that the counter failed to count was last logged.
    failed: &'a LastLogged,
}

impl RequestLimits {
    /// The default limits that `config` sets for every route, counted by
    /// `counters` under keys made by `keys`, which every instance that
    /// shares the counters must share. Fails when the window is not a
    /// second to a day.
    pub fn new(
        config: &RequestLimitsConfig,
        keys: AttemptKeys,
        counters: RequestCounters,
    ) -> anyhow::Result<Self> {
        let default = Quota::new(
            DEFAULT_BUCKET.to_owned(),
            config.per_principal,
            config.per_address,
            config.window,
        )
        .context("APP_RATE_LIMIT_WINDOW_SECS")?;
        Ok(Self {
            counters,
            keys,
            default,
            routes: Vec::new(),
            without_address: Arc::default(),
            principals_failed: Arc::default(),
            addresses_failed: Arc::default(),
        })
    }

    /// No limit at all, as by default: every request goes through, and
    /// nothing is counted.
    pub fn off() -> Self {
        Self::new(
            &RequestLimitsConfig::default(),
            AttemptKeys::random(),
            RequestCounters::in_memory(),
        )
        .expect("the default window, a minute, is valid")
    }

    /// The same limits, with `routes` counting apart, against limits of
    /// their own. Fails when a window is not a second to a day.
    pub fn with_routes(
        mut self,
        routes: impl IntoIterator<Item = RouteLimit>,
    ) -> anyhow::Result<Self> {
        for route in routes {
            let quota = Quota::new(
                format!("{} {}", route.method, route.route),
                route.per_principal,
                route.per_address,
                route.window,
            )?;
            self.routes
                .retain(|(method, path, _)| !(*method == route.method && *path == route.route));
            self.routes.push((route.method, route.route, quota));
        }
        Ok(self)
    }

    /// Whether any request is ever counted.
    pub fn is_on(&self) -> bool {
        !self.default.is_off() || self.routes.iter().any(|(_, _, quota)| !quota.is_off())
    }

    /// The bucket that a request to `route` with `method` counts in: the
    /// route's own, or the default. The router runs a route's `GET` handler
    /// for a `HEAD` request, so `HEAD` counts against the route's `GET`
    /// limits, unless it has limits of its own.
    fn quota(&self, method: &Method, route: Option<&str>) -> &Quota {
        let own = |method: &Method| {
            route.and_then(|route| {
                self.routes
                    .iter()
                    .find(|(own, path, _)| own == method && *path == route)
            })
        };
        let found = match own(method) {
            None if *method == Method::HEAD => own(&Method::GET),
            found => found,
        };
        found.map_or(&self.default, |(_, _, quota)| quota)
    }

    /// What `actor`'s request counts against in `quota`: its principal's
    /// count when it is signed in, its address's when it is anonymous.
    /// Nothing when that limit is off, or the anonymous caller's address
    /// is unknown, as the limits on attempts skip it (ADR 0038): then the
    /// limit holds nobody, so a WARN says so.
    fn counted(&self, quota: &Quota, actor: &Actor) -> Option<Counted<'_>> {
        if let Some(id) = actor.principal_id() {
            return quota.per_principal.map(|limit| Counted {
                counter: &*self.counters.principals,
                against: AttemptLimit {
                    key: self.keys.requests_by(&quota.count, id),
                    limit,
                },
                callers: "signed-in",
                failed: &self.principals_failed,
            });
        }
        let limit = quota.per_address?;
        let Some(ip) = actor.source_ip() else {
            if self.without_address.is_due(Instant::now()) {
                tracing::warn!(
                    "an anonymous request came without its caller's address, so no limit on \
                     requests holds it: check that APP_CLIENT_IP_HEADER names the header that \
                     the proxy always sets; such requests in the next {LOG_EVERY:?} are not logged"
                );
            }
            return None;
        };
        Some(Counted {
            counter: &*self.counters.addresses,
            against: AttemptLimit {
                key: self.keys.requests_from(&quota.count, ip),
                limit,
            },
            callers: "anonymous",
            failed: &self.addresses_failed,
        })
    }
}

/// Runs the script that counts requests on the identity module's cache
/// server, through [`RedisAttemptLimiter::check`], on one key of the kind
/// that the counts use, `server:requests:<hex>`, by which no caller's
/// requests are counted, for a second. A server that refuses it, as one
/// whose ACL does not allow `EVAL`, or `GET`, `INCR`, `PTTL` and `PEXPIRE`
/// on `server:requests:*`, does, would fail every request that is counted
/// until it is changed. The start's check of the attempts' script (ADR
/// 0096) does not show it: that script runs on the attempts' keys, and not
/// at all where nothing counts attempts. So `serve` calls this once as it
/// starts, when a limit on requests is on, and stops on the error it
/// returns, which names the variable that set the server's URL, never the
/// URL, and what the server answered. `work` counts no requests, and does
/// not call it. A server that does not answer is no refusal: it warns, and
/// `serve` starts. Where the counts are in this process's memory, `None`,
/// nothing is run.
pub async fn check_request_script(cache_server: Option<&RedisCache>) -> Result<(), Unchecked> {
    let Some(server) = cache_server else {
        return Ok(());
    };
    match RedisAttemptLimiter::with_prefix(server.clone(), KEY_PREFIX)
        .check()
        .await
    {
        Err(Unchecked::NoAnswer { cache, error }) => {
            tracing::warn!(
                cache = %cache,
                error,
                "the identity module's cache server did not answer as this process started, so \
                 whether it runs the script that counts requests was not checked: every request \
                 that a limit counts fails while it does not answer"
            );
            Ok(())
        }
        outcome => outcome,
    }
}

/// Holds each request to its route's limits, or the default's: counts it
/// against its caller, then lets it through, or refuses it with 429 once
/// the caller has made its most requests in the window.
///
/// It runs after the caller is known (`auth::resolve_actor`), on the routes
/// alone: never on the health probes, an unknown path or a method a route
/// does not take. Over REST, the refusal is problem details,
/// `request.too_many_requests`; at `POST /graphql`, GraphQL's errors, with
/// `extensions.code` `TOO_MANY_REQUESTS` and `retryAfter`; at the token
/// endpoint, OAuth's `temporarily_unavailable`, as its own refusals are.
/// Each carries `Retry-After`, `RateLimit-Policy` and `RateLimit`. When the
/// counts cannot be had, the request fails with 500, as the limits on
/// attempts do: an outage of the store never lifts a limit.
pub async fn limit_requests(
    State(limits): State<Arc<RequestLimits>>,
    request: Request,
    next: Next,
) -> Response {
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(MatchedPath::as_str);
    let quota = limits.quota(request.method(), route);
    let counted = request
        .extensions()
        .get::<Actor>()
        .and_then(|actor| limits.counted(quota, actor));
    let Some(counted) = counted else {
        return next.run(request).await;
    };
    let form = Form::of(request.method(), route);
    match counted
        .counter
        .attempt(AttemptFlow::Request, &[counted.against])
        .await
    {
        Ok(Attempt::Allowed) => next.run(request).await,
        Ok(Attempt::Refused { retry_after }) => {
            if quota.logged.is_due(Instant::now()) {
                // The bucket only, which names a route: never the caller.
                tracing::info!(
                    bucket = %quota.name,
                    "too many requests: refused; refusals in this bucket in the next \
                     {LOG_EVERY:?} are not logged"
                );
            }
            refusal(quota, counted.against.limit, retry_after, form)
        }
        Err(err) => {
            // A flood can pause its own counts, and each request then fails.
            let logged = counted.failed.is_due(Instant::now());
            if logged {
                tracing::error!(
                    callers = counted.callers,
                    error = err.source().unwrap_or(&err),
                    details = ?err,
                    "a request could not be counted against its limit, so it failed; such \
                     requests of these callers in the next {LOG_EVERY:?} are not logged"
                );
            }
            let mut response = uncounted(&err, form);
            if !logged {
                response.extensions_mut().insert(Unlogged);
            }
            response
        }
    }
}

/// The form a route answers in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Form {
    /// Problem details, as every REST route.
    Problem,
    /// GraphQL's errors: `POST /graphql`.
    GraphQl,
    /// OAuth's errors: the token endpoint.
    OAuth,
}

impl Form {
    fn of(method: &Method, route: Option<&str>) -> Self {
        match (method, route) {
            (&Method::POST, Some("/graphql")) => Self::GraphQl,
            (&Method::POST, Some(TOKEN_PATH)) => Self::OAuth,
            _ => Self::Problem,
        }
    }
}

/// An OAuth error (RFC 6749, section 5.2), which no cache may keep.
fn oauth_error(status: StatusCode, error: &str, description: &str) -> Response {
    let body = serde_json::json!({ "error": error, "error_description": description });
    (
        status,
        [(header::CACHE_CONTROL, HeaderValue::from_static("no-store"))],
        Json(body),
    )
        .into_response()
}

/// The 500 of a request that the store failed to count, in the route's
/// `form`. `POST /graphql` answers problem details, as it does to whatever
/// fails before GraphQL sees the request.
fn uncounted(err: &AppError, form: Form) -> Response {
    let status = StatusCode::INTERNAL_SERVER_ERROR;
    match form {
        Form::Problem | Form::GraphQl => problem(status, err.code(), err.message()),
        Form::OAuth => oauth_error(status, "server_error", "internal error"),
    }
}

/// The 429 of a request past `limit`, which allows one again after
/// `retry_after`, in the route's `form`.
fn refusal(quota: &Quota, limit: Limit, retry_after: TimeDelta, form: Form) -> Response {
    let wait = retry_after.to_std().unwrap_or(Duration::from_secs(1));
    let err = AppError::too_many_requests(
        TOO_MANY_REQUESTS,
        "too many requests: try again once the wait that Retry-After gives has passed",
        wait,
    );
    let mut response = match form {
        Form::Problem => ApiError(err).into_response(),
        Form::GraphQl => {
            // A request error, before any operation runs: `errors` alone.
            let error = graphql_error(err);
            let body = serde_json::json!({
                "errors": [{ "message": error.message, "extensions": error.extensions }],
            });
            (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::CONTENT_TYPE, GRAPHQL_RESPONSE)],
                Json(body),
            )
                .into_response()
        }
        // As the endpoint answers past its own limit on attempts (ADR 0038).
        Form::OAuth => oauth_error(
            StatusCode::TOO_MANY_REQUESTS,
            "temporarily_unavailable",
            "too many requests: wait as long as Retry-After says, then try again",
        ),
    };
    response.headers_mut().insert(
        header::RETRY_AFTER,
        HeaderValue::from(retry_after_secs(wait)),
    );
    let name = structured_string(&quota.name);
    let window = limit.window.num_seconds();
    let policy = format!("{name};q={};w={window}", limit.max);
    // Nothing available (`a`) for the rest of the window (`w`).
    let left = format!("{name};a=0;w={}", retry_after_secs(wait));
    for (header, value) in [(RATE_LIMIT_POLICY, policy), (RATE_LIMIT, left)] {
        if let Ok(value) = HeaderValue::from_str(&value) {
            response.headers_mut().insert(header, value);
        }
    }
    response
}

/// `name` as a structured field's string (RFC 9651): in quotes, with `"`
/// and `\` escaped, and any byte outside printable ASCII left out.
fn structured_string(name: &str) -> String {
    let mut quoted = String::with_capacity(name.len() + 2);
    quoted.push('"');
    for c in name.chars().filter(|c| (' '..='~').contains(c)) {
        if c == '"' || c == '\\' {
            quoted.push('\\');
        }
        let _ = quoted.write_char(c);
    }
    quoted.push('"');
    quoted
}

#[cfg(test)]
mod tests {
    use std::{
        net::{IpAddr, Ipv4Addr},
        sync::LazyLock,
    };

    use async_trait::async_trait;
    use axum::{Router, body::Body, middleware, routing::get};
    use identity_domain::AttemptKey;
    use tower::ServiceExt;
    use tracing::instrument::WithSubscriber as _;
    use tracing_subscriber::layer::SubscriberExt as _;
    use uuid::Uuid;

    use super::*;
    use crate::observability::{HttpMetrics, observe};

    /// Records the keys it is asked about, and counts them in memory.
    #[derive(Default)]
    struct Recording {
        asked: Mutex<Vec<AttemptKey>>,
        counts: InMemoryAttemptLimiter,
    }

    #[async_trait]
    impl AttemptLimiter for Recording {
        async fn attempt(
            &self,
            flow: AttemptFlow,
            limits: &[AttemptLimit],
        ) -> Result<Attempt, AppError> {
            assert_eq!(flow, AttemptFlow::Request);
            self.asked
                .lock()
                .unwrap()
                .extend(limits.iter().map(|limit| limit.key));
            self.counts.attempt(flow, limits).await
        }

        async fn delete_ended(&self, limit: u32) -> Result<u64, AppError> {
            self.counts.delete_ended(limit).await
        }
    }

    const IP: IpAddr = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7));

    /// The same keys at each call, so that two limits can share a count.
    fn keys() -> AttemptKeys {
        static KEYS: LazyLock<AttemptKeys> = LazyLock::new(AttemptKeys::random);
        KEYS.clone()
    }

    fn config(per_principal: u32, per_address: u32) -> RequestLimitsConfig {
        RequestLimitsConfig {
            window: Duration::from_secs(60),
            per_principal,
            per_address,
        }
    }

    /// One counter for both kinds of callers.
    fn both(counter: Arc<dyn AttemptLimiter>) -> RequestCounters {
        RequestCounters {
            principals: counter.clone(),
            addresses: counter,
        }
    }

    fn limits(config: &RequestLimitsConfig, counter: Arc<Recording>) -> RequestLimits {
        RequestLimits::new(config, keys(), both(counter)).unwrap()
    }

    /// Two routes behind the limits, as the router has them, with the
    /// caller `actor` already resolved.
    fn router(limits: RequestLimits) -> Router {
        Router::new()
            .route(
                "/things",
                get(|| async { "things" }).post(|| async { "posted" }),
            )
            .route("/graphql", get(|| async { "page" }).post(|| async { "{}" }))
            .route_layer(middleware::from_fn_with_state(
                Arc::new(limits),
                limit_requests,
            ))
    }

    /// The token endpoint behind the limits, which answers in OAuth's form.
    fn token_router(limits: RequestLimits) -> Router {
        Router::new()
            .route(TOKEN_PATH, axum::routing::post(|| async { "{}" }))
            .route_layer(middleware::from_fn_with_state(
                Arc::new(limits),
                limit_requests,
            ))
    }

    async fn send(router: &Router, method: Method, path: &str, actor: Actor) -> Response {
        let mut request = Request::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())
            .unwrap();
        request.extensions_mut().insert(actor);
        router.clone().oneshot(request).await.unwrap()
    }

    async fn json(response: Response) -> serde_json::Value {
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    #[tokio::test]
    async fn the_request_past_the_limit_is_refused_until_the_window_ends() {
        let router = router(limits(&config(0, 3), Arc::default()));
        let anonymous = || Actor::anonymous().with_source_ip(IP);

        for _ in 0..3 {
            let response = send(&router, Method::GET, "/things", anonymous()).await;
            assert_eq!(response.status(), StatusCode::OK);
        }
        let refused = send(&router, Method::GET, "/things", anonymous()).await;

        assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
        let headers = refused.headers().clone();
        let wait: u64 = headers[header::RETRY_AFTER]
            .to_str()
            .unwrap()
            .parse()
            .unwrap();
        assert!((1..=60).contains(&wait), "{wait}");
        assert_eq!(headers[RATE_LIMIT_POLICY], r#""default";q=3;w=60"#);
        assert_eq!(
            headers[RATE_LIMIT].to_str().unwrap(),
            format!(r#""default";a=0;w={wait}"#)
        );
        let problem = json(refused).await;
        assert_eq!(problem["status"], 429);
        assert_eq!(problem["code"], TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn a_window_made_shorter_releases_the_callers_that_the_old_one_refused() {
        let store = Arc::new(Recording::default());
        let of = |per_address, window| {
            let config = RequestLimitsConfig {
                window: Duration::from_secs(window),
                ..config(0, per_address)
            };
            router(limits(&config, store.clone()))
        };
        let status = async |router: Router| {
            let anonymous = Actor::anonymous().with_source_ip(IP);
            send(&router, Method::GET, "/things", anonymous)
                .await
                .status()
        };
        let (a_day, a_minute) = (24 * 60 * 60, 60);
        assert_eq!(status(of(1, a_day)).await, StatusCode::OK);
        assert_eq!(status(of(1, a_day)).await, StatusCode::TOO_MANY_REQUESTS);

        // As `serve` started again with another window, on the same store.
        assert_eq!(status(of(1, a_minute)).await, StatusCode::OK);
        assert_eq!(status(of(1, a_minute)).await, StatusCode::TOO_MANY_REQUESTS);
        // Another most in the same window goes on from its count.
        assert_eq!(status(of(2, a_minute)).await, StatusCode::OK);
        assert_eq!(status(of(2, a_minute)).await, StatusCode::TOO_MANY_REQUESTS);
    }

    #[test]
    fn a_buckets_refusals_are_logged_once_in_a_while() {
        let logged = LastLogged::default();
        let first = Instant::now();

        assert!(logged.is_due(first));
        assert!(!logged.is_due(first));
        assert!(!logged.is_due(first + LOG_EVERY - Duration::from_millis(1)));
        assert!(logged.is_due(first + LOG_EVERY));
        assert!(!logged.is_due(first + LOG_EVERY));
        assert!(LastLogged::default().is_due(first), "another bucket's");
    }

    /// The events of this module, of the counts it keeps in memory, and of
    /// what logs a request that failed, that a subscriber sees, by their
    /// fields.
    #[derive(Clone, Default)]
    struct Events(Arc<Mutex<Vec<String>>>);

    impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for Events {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _: tracing_subscriber::layer::Context<'_, S>,
        ) {
            struct Fields(String);
            impl tracing::field::Visit for Fields {
                fn record_debug(
                    &mut self,
                    field: &tracing::field::Field,
                    value: &dyn std::fmt::Debug,
                ) {
                    let _ = write!(self.0, " {field}={value:?}");
                }
            }
            let targets = [
                "framework::rate_limits",
                "framework::observability",
                "identity_infrastructure::attempts",
                "web::error",
            ];
            if targets.contains(&event.metadata().target()) {
                let mut fields = Fields(event.metadata().level().to_string());
                event.record(&mut fields);
                self.0.lock().unwrap().push(fields.0);
            }
        }
    }

    /// The [`Events`] that `act` logs.
    async fn events_of(act: impl AsyncFn()) -> Vec<String> {
        let events = Events::default();
        async {
            // `tracing` asks whether anyone listens at a call site as a
            // thread first reaches it, and keeps that thread's answer for
            // all of them. Another test, which listens to nothing, may be
            // first: so reach it here, then have it ask again.
            act().await;
            tracing::callsite::rebuild_interest_cache();
            events.0.lock().unwrap().clear();
            act().await;
        }
        .with_subscriber(tracing_subscriber::registry().with(events.clone()))
        .await;
        std::mem::take(&mut *events.0.lock().unwrap())
    }

    #[tokio::test]
    async fn a_flood_of_refusals_is_logged_once_for_each_bucket_and_never_names_the_caller() {
        let uploads = RouteLimit {
            method: Method::POST,
            route: "/things",
            per_principal: 0,
            per_address: 1,
            window: Duration::from_secs(60),
        };
        let flood = async || {
            let limits = limits(&config(0, 1), Arc::default())
                .with_routes([uploads.clone()])
                .unwrap();
            let router = router(limits);
            for method in [Method::GET, Method::POST] {
                for _ in 0..20 {
                    let anonymous = Actor::anonymous().with_source_ip(IP);
                    send(&router, method.clone(), "/things", anonymous).await;
                }
            }
        };

        let events = events_of(flood).await;

        let [default, own] = events.as_slice() else {
            panic!("one event for each bucket: {events:#?}");
        };
        assert!(
            default.starts_with("INFO") && default.contains("bucket=default"),
            "{default}"
        );
        assert!(own.contains("bucket=POST /things"), "{own}");
        for event in [default, own] {
            assert!(event.contains("too many requests: refused"), "{event}");
            assert!(!event.contains("203.0.113.7"), "{event}");
        }
    }

    #[tokio::test]
    async fn graphql_is_refused_with_graphql_errors() {
        let router = router(limits(&config(0, 1), Arc::default()));
        let anonymous = || Actor::anonymous().with_source_ip(IP);
        assert_eq!(
            send(&router, Method::POST, "/graphql", anonymous())
                .await
                .status(),
            StatusCode::OK
        );

        let refused = send(&router, Method::POST, "/graphql", anonymous()).await;

        assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(refused.headers()[header::CONTENT_TYPE], GRAPHQL_RESPONSE);
        let wait = refused.headers()[header::RETRY_AFTER].clone();
        let body = json(refused).await;
        let extensions = &body["errors"][0]["extensions"];
        assert_eq!(extensions["code"], "TOO_MANY_REQUESTS");
        assert_eq!(extensions["reason"], TOO_MANY_REQUESTS);
        assert_eq!(extensions["retryAfter"].to_string(), wait.to_str().unwrap());
        assert!(body.get("data").is_none(), "no operation ran: {body}");
        // The page, GraphiQL's, is a route like any other.
        let page = send(&router, Method::GET, "/graphql", anonymous()).await;
        assert_eq!(page.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(json(page).await["code"], TOO_MANY_REQUESTS);
    }

    #[tokio::test]
    async fn the_token_endpoint_is_refused_in_oauths_form() {
        let router = token_router(limits(&config(0, 1), Arc::default()));
        let anonymous = || Actor::anonymous().with_source_ip(IP);
        let first = send(&router, Method::POST, TOKEN_PATH, anonymous()).await;
        assert_eq!(first.status(), StatusCode::OK);

        let refused = send(&router, Method::POST, TOKEN_PATH, anonymous()).await;

        assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(refused.headers()[header::CACHE_CONTROL], "no-store");
        assert!(refused.headers().contains_key(header::RETRY_AFTER));
        assert_eq!(
            refused.headers()[RATE_LIMIT_POLICY],
            r#""default";q=1;w=60"#
        );
        assert_eq!(json(refused).await["error"], "temporarily_unavailable");
    }

    #[tokio::test]
    async fn a_signed_in_caller_counts_by_principal_and_an_anonymous_one_by_address() {
        let limiter = Arc::new(Recording::default());
        let router = router(limits(&config(2, 1), limiter.clone()));
        let (ada, bob) = (Uuid::now_v7(), Uuid::now_v7());

        for _ in 0..2 {
            let response = send(
                &router,
                Method::GET,
                "/things",
                Actor::user(ada).with_source_ip(IP),
            )
            .await;
            assert_eq!(response.status(), StatusCode::OK);
        }
        let refused = send(
            &router,
            Method::GET,
            "/things",
            Actor::user(ada).with_source_ip(IP),
        )
        .await;
        assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            refused.headers()[RATE_LIMIT_POLICY],
            r#""default";q=2;w=60"#
        );
        let others = [
            Actor::user(bob).with_source_ip(IP),
            Actor::service_account(Uuid::now_v7()).with_source_ip(IP),
            Actor::anonymous().with_source_ip(IP),
        ];
        for actor in others {
            let response = send(&router, Method::GET, "/things", actor).await;
            assert_eq!(response.status(), StatusCode::OK, "each counts on its own");
        }

        let keys = keys();
        let asked = limiter.asked.lock().unwrap().clone();
        // By the bucket's name and window, and the caller.
        assert_eq!(asked[0], keys.requests_by("default;w=60", ada));
        assert_eq!(asked[3], keys.requests_by("default;w=60", bob));
        assert_eq!(asked[5], keys.requests_from("default;w=60", IP));
    }

    #[tokio::test]
    async fn nothing_is_counted_when_the_limit_is_off_or_the_address_unknown() {
        let limiter = Arc::new(Recording::default());
        let router = router(limits(&config(0, 1), limiter.clone()));

        for _ in 0..3 {
            let signed_in =
                send(&router, Method::GET, "/things", Actor::user(Uuid::now_v7())).await;
            assert_eq!(signed_in.status(), StatusCode::OK);
            let nowhere = send(&router, Method::GET, "/things", Actor::anonymous()).await;
            assert_eq!(nowhere.status(), StatusCode::OK);
        }

        assert!(limiter.asked.lock().unwrap().is_empty());
        assert!(!RequestLimits::off().is_on());
    }

    #[tokio::test]
    async fn requests_without_an_address_to_count_by_are_warned_of_once_in_a_while() {
        let send_some = async |per_address, actor: fn() -> Actor| {
            let router = router(limits(&config(0, per_address), Arc::default()));
            for _ in 0..20 {
                let response = send(&router, Method::GET, "/things", actor()).await;
                assert_eq!(response.status(), StatusCode::OK);
            }
        };

        let without_address = events_of(async || send_some(20, Actor::anonymous).await).await;
        let limit_off = events_of(async || send_some(0, Actor::anonymous).await).await;
        let signed_in =
            events_of(async || send_some(20, || Actor::user(Uuid::now_v7())).await).await;

        let [event] = without_address.as_slice() else {
            panic!("one event: {without_address:#?}");
        };
        assert!(
            event.starts_with("WARN") && event.contains("APP_CLIENT_IP_HEADER"),
            "{event}"
        );
        assert!(limit_off.is_empty(), "no limit to hold them: {limit_off:?}");
        assert!(signed_in.is_empty(), "counted by its id: {signed_in:?}");
    }

    #[tokio::test]
    async fn a_counter_that_fails_for_one_kind_of_caller_fails_no_other() {
        let working = || Arc::new(Recording::default());
        let status = async |counters: RequestCounters, actor: Actor| {
            let limits = RequestLimits::new(&config(5, 5), keys(), counters).unwrap();
            send(&router(limits), Method::GET, "/things", actor)
                .await
                .status()
        };
        let anonymous = || Actor::anonymous().with_source_ip(IP);
        let signed_in = || Actor::user(Uuid::now_v7()).with_source_ip(IP);

        // As while a flood of anonymous requests has its counts paused.
        let addresses_down = RequestCounters {
            principals: working(),
            addresses: Arc::new(Down),
        };
        assert_eq!(
            status(addresses_down.clone(), signed_in()).await,
            StatusCode::OK
        );
        assert_eq!(
            status(addresses_down, anonymous()).await,
            StatusCode::INTERNAL_SERVER_ERROR
        );
        let principals_down = RequestCounters {
            principals: Arc::new(Down),
            addresses: working(),
        };
        assert_eq!(
            status(principals_down.clone(), anonymous()).await,
            StatusCode::OK
        );
        assert_eq!(
            status(principals_down, signed_in()).await,
            StatusCode::INTERNAL_SERVER_ERROR
        );
    }

    #[tokio::test]
    async fn counts_in_memory_that_start_again_say_so() {
        let from = async |addresses: u8| {
            let counters = RequestCounters::holding_at_most(10);
            let router = router(RequestLimits::new(&config(1, 1), keys(), counters).unwrap());
            for n in 0..addresses {
                let ip = Ipv4Addr::new(203, 0, 113, n).into();
                let actor = Actor::anonymous().with_source_ip(ip);
                let response = send(&router, Method::GET, "/things", actor).await;
                assert_eq!(response.status(), StatusCode::OK);
            }
        };

        let full = events_of(async || from(10).await).await;
        let past_it = events_of(async || from(11).await).await;

        assert!(full.is_empty(), "{full:?}");
        let [event] = past_it.as_slice() else {
            panic!("one event: {past_it:#?}");
        };
        assert!(
            event.starts_with("WARN") && event.contains("open=10 most=10"),
            "{event}"
        );
    }

    #[tokio::test]
    async fn a_flood_of_addresses_makes_no_signed_in_caller_start_again() {
        let counters = RequestCounters::holding_at_most(10);
        let limits = RequestLimits::new(&config(1, 1), keys(), counters).unwrap();
        let router = router(limits);
        let ada = Uuid::now_v7();
        let status = async |actor| send(&router, Method::GET, "/things", actor).await.status();
        let from = |n: u8| Actor::anonymous().with_source_ip(Ipv4Addr::new(203, 0, 113, n).into());
        assert_eq!(status(Actor::user(ada)).await, StatusCode::OK);
        assert_eq!(status(from(0)).await, StatusCode::OK);
        assert_eq!(status(from(0)).await, StatusCode::TOO_MANY_REQUESTS);

        for n in 1..=10 {
            assert_eq!(status(from(n)).await, StatusCode::OK);
        }

        assert_eq!(status(from(0)).await, StatusCode::OK, "it started again");
        assert_eq!(
            status(Actor::user(ada)).await,
            StatusCode::TOO_MANY_REQUESTS
        );
    }

    #[tokio::test]
    async fn with_both_limits_off_no_request_reaches_the_store() {
        let limiter = Arc::new(Recording::default());
        let router = router(limits(&config(0, 0), limiter.clone()));

        for actor in [
            Actor::anonymous().with_source_ip(IP),
            Actor::user(Uuid::now_v7()).with_source_ip(IP),
        ] {
            let response = send(&router, Method::GET, "/things", actor).await;
            assert_eq!(response.status(), StatusCode::OK);
        }

        assert!(limiter.asked.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_route_with_limits_of_its_own_counts_apart() {
        let limiter = Arc::new(Recording::default());
        let limits = limits(&config(0, 2), limiter.clone())
            .with_routes([
                RouteLimit {
                    method: Method::POST,
                    route: "/things",
                    per_principal: 0,
                    per_address: 1,
                    window: Duration::from_secs(10),
                },
                RouteLimit {
                    method: Method::GET,
                    route: "/graphql",
                    per_principal: 0,
                    per_address: 0,
                    window: Duration::from_secs(10),
                },
            ])
            .unwrap();
        let router = router(limits);
        let anonymous = || Actor::anonymous().with_source_ip(IP);

        assert_eq!(
            send(&router, Method::POST, "/things", anonymous())
                .await
                .status(),
            StatusCode::OK
        );
        let refused = send(&router, Method::POST, "/things", anonymous()).await;
        assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            refused.headers()[RATE_LIMIT_POLICY],
            r#""POST /things";q=1;w=10"#
        );
        for _ in 0..2 {
            let response = send(&router, Method::GET, "/things", anonymous()).await;
            assert_eq!(
                response.status(),
                StatusCode::OK,
                "the default's count is its own"
            );
        }
        for _ in 0..3 {
            let page = send(&router, Method::GET, "/graphql", anonymous()).await;
            assert_eq!(
                page.status(),
                StatusCode::OK,
                "a route without limits is never counted"
            );
        }
        assert_eq!(
            limiter.asked.lock().unwrap()[0],
            keys().requests_from("POST /things;w=10", IP)
        );
    }

    #[tokio::test]
    async fn a_head_request_counts_against_the_limits_of_the_get_it_runs() {
        let limiter = Arc::new(Recording::default());
        let limits = limits(&config(0, 5), limiter.clone())
            .with_routes([RouteLimit {
                method: Method::GET,
                route: "/things",
                per_principal: 0,
                per_address: 1,
                window: Duration::from_secs(10),
            }])
            .unwrap();
        let router = router(limits);
        let anonymous = || Actor::anonymous().with_source_ip(IP);

        // The router runs the GET handler for a HEAD request.
        let first = send(&router, Method::HEAD, "/things", anonymous()).await;
        assert_eq!(first.status(), StatusCode::OK);
        let refused = send(&router, Method::HEAD, "/things", anonymous()).await;

        assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(
            refused.headers()[RATE_LIMIT_POLICY],
            r#""GET /things";q=1;w=10"#
        );
        let get = send(&router, Method::GET, "/things", anonymous()).await;
        assert_eq!(get.status(), StatusCode::TOO_MANY_REQUESTS, "one count");
        assert_eq!(
            limiter.asked.lock().unwrap()[0],
            keys().requests_from("GET /things;w=10", IP)
        );
    }

    /// A store that cannot count, as Redis while it is down.
    struct Down;

    #[async_trait]
    impl AttemptLimiter for Down {
        async fn attempt(
            &self,
            _flow: AttemptFlow,
            _limits: &[AttemptLimit],
        ) -> Result<Attempt, AppError> {
            Err(AppError::internal("the store is down"))
        }

        async fn delete_ended(&self, _: u32) -> Result<u64, AppError> {
            Err(AppError::internal("the store is down"))
        }
    }

    #[tokio::test]
    async fn a_store_that_cannot_count_fails_the_request() {
        let limits = RequestLimits::new(&config(0, 5), keys(), both(Arc::new(Down))).unwrap();
        let router = router(limits);

        let response = send(
            &router,
            Method::GET,
            "/things",
            Actor::anonymous().with_source_ip(IP),
        )
        .await;

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        let problem = json(response).await;
        assert_eq!(problem["code"], "internal");
        assert!(
            !problem.to_string().contains("the store is down"),
            "{problem}"
        );
    }

    #[tokio::test]
    async fn requests_that_cannot_be_counted_are_logged_once_in_a_while_for_each_kind_of_caller() {
        let flood = async || {
            let counters = both(Arc::new(Down));
            let limits = RequestLimits::new(&config(5, 5), keys(), counters).unwrap();
            // Inside what logs each request that failed, as `App` has it.
            let metrics = HttpMetrics::new(&opentelemetry::global::meter("test"));
            let router = router(limits).layer(middleware::from_fn_with_state(metrics, observe));
            for actor in [
                Actor::anonymous().with_source_ip(IP),
                Actor::user(Uuid::now_v7()).with_source_ip(IP),
            ] {
                for _ in 0..20 {
                    let response = send(&router, Method::GET, "/things", actor.clone()).await;
                    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
                }
            }
        };

        let events = events_of(flood).await;

        let [anonymous, its_request, signed_in, the_others] = events.as_slice() else {
            panic!("a cause and a request for each kind of caller: {events:#?}");
        };
        for (cause, callers) in [(anonymous, "anonymous"), (signed_in, "signed-in")] {
            assert!(
                cause.starts_with("ERROR") && cause.contains("could not be counted"),
                "{cause}"
            );
            assert!(cause.contains(&format!("callers={callers:?}")), "{cause}");
            assert!(cause.contains("error=the store is down"), "{cause}");
            assert!(!cause.contains("203.0.113.7"), "{cause}");
        }
        for request in [its_request, the_others] {
            assert!(
                request.starts_with("WARN") && request.contains("the request failed"),
                "{request}"
            );
        }
    }

    #[tokio::test]
    async fn the_token_endpoint_fails_in_oauths_form_when_the_store_cannot_count() {
        let limits = RequestLimits::new(&config(0, 5), keys(), both(Arc::new(Down))).unwrap();
        let router = token_router(limits);

        let response = send(
            &router,
            Method::POST,
            TOKEN_PATH,
            Actor::anonymous().with_source_ip(IP),
        )
        .await;

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(response.headers()[header::CACHE_CONTROL], "no-store");
        assert!(!response.headers().contains_key(header::RETRY_AFTER));
        let body = json(response).await;
        assert_eq!(body["error"], "server_error");
        assert_eq!(body["error_description"], "internal error");
    }

    /// What a refusal does is shown with the binary (`tests/commands.rs`).
    #[tokio::test]
    async fn the_scripts_check_passes_without_a_cache_server_and_where_none_answers() {
        assert!(check_request_script(None).await.is_ok());

        // Nothing listens on port 1.
        let connection = platform::cache::redis_connection("redis://127.0.0.1:1").unwrap();
        let down = RedisCache::new("IDENTITY_CACHE_URL", connection.clone(), connection);
        assert!(
            check_request_script(Some(&down)).await.is_ok(),
            "no answer is no refusal"
        );
    }

    #[test]
    fn a_window_is_a_second_to_a_day() {
        for secs in [0, 86_401] {
            let config = RequestLimitsConfig {
                window: Duration::from_secs(secs),
                ..config(1, 1)
            };
            let err = RequestLimits::new(&config, keys(), RequestCounters::in_memory())
                .err()
                .expect("refused");
            assert!(
                format!("{err:#}").contains("APP_RATE_LIMIT_WINDOW_SECS"),
                "{err:#}"
            );
        }
        let route = RouteLimit {
            method: Method::GET,
            route: "/things",
            per_principal: 1,
            per_address: 1,
            window: Duration::ZERO,
        };
        assert!(RequestLimits::off().with_routes([route]).is_err());
    }

    #[test]
    fn names_are_structured_strings() {
        assert_eq!(structured_string("default"), r#""default""#);
        assert_eq!(structured_string(r#"a "b" \c"#), r#""a \"b\" \\c""#);
        assert_eq!(structured_string("é\n"), r#""""#);
    }
}
