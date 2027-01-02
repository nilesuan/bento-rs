//! Configuration, read once at startup from environment variables.
//! `.env.example` lists the server's own variables, with their defaults but
//! for those its header names. OpenTelemetry's, `OTEL_*`, are in
//! docs/guides/observability.md.

use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fmt,
    net::{IpAddr, SocketAddr},
    num::{NonZeroU16, NonZeroU32, NonZeroUsize},
    path::PathBuf,
    str::FromStr,
    time::Duration,
};

use uuid::Uuid;

use crate::{
    environment::{self, NotUtf8},
    hosts::AllowedHost,
};

/// The longest a retention period may be: ten years, so that it is always
/// a date away from now.
pub const MAX_RETENTION_DAYS: u32 = 3650;

#[derive(Debug, Clone)]
pub struct Config {
    pub http: HttpConfig,
    pub database: DatabaseConfig,
    /// The central cache server (`CACHE_URL`, and `CACHE_READ_URL` for a
    /// replica), if there is one.
    pub cache: Option<Endpoints>,
    /// Where each module keeps its data and its cache, by module name: the
    /// central database and cache, unless the module has its own.
    pub modules: BTreeMap<String, ModuleConfig>,
    pub log: LogConfig,
    pub telemetry: TelemetryConfig,
    pub encryption: EncryptionConfig,
    pub auth: AuthConfig,
    /// The ids of the users and service accounts that may be admins
    /// (`ACCESS_ADMINS`, separated by commas): nobody else gets an admin's
    /// power, whatever the database says (ADR 0183). None while it is unset
    /// or blank: whoever holds the role is one.
    pub admins: Option<BTreeSet<Uuid>>,
    pub mail: MailConfig,
    pub jobs: JobsConfig,
    pub workers: WorkersConfig,
    pub seed: SeedConfig,
}

/// How the modules keep what must not be readable in their databases, such
/// as an email that waits to be sent: encrypted, with a key of the module's
/// own, which a root key locks (ADR 0180).
#[derive(Clone)]
pub struct EncryptionConfig {
    pub mode: EncryptionMode,
    /// The root key (`APP_ENCRYPTION_KEY`): at least 32 bytes, secret, and
    /// the same on every instance. Every command that wires the modules
    /// needs it, unless `mode` is [`EncryptionMode::Off`] and nothing is
    /// encrypted yet.
    pub key: Option<String>,
    /// The root keys that `key` replaced (`APP_ENCRYPTION_PREVIOUS_KEYS`,
    /// separated by commas): they lock nothing any more, and still open what
    /// they locked.
    pub previous_keys: Vec<String>,
}

/// Written by hand so that no key reaches the logs.
impl fmt::Debug for EncryptionConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let previous = self.previous_keys.len();
        f.debug_struct("EncryptionConfig")
            .field("mode", &self.mode)
            .field("key", &self.key.as_ref().map(|_| "<redacted>"))
            .field("previous_keys", &format_args!("[<redacted>; {previous}]"))
            .finish()
    }
}

/// Whether the modules encrypt what they list: `APP_ENCRYPTION`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncryptionMode {
    /// What is written is encrypted, and only that counts (`on`, the
    /// default): a value that someone writes into the database by hand does
    /// not.
    On,
    /// What is written is encrypted, and kept readable as well where a
    /// release or a setting before this one looks for it; and readable
    /// values still count (`both`). For the time in between: from a release
    /// without encryption, or from `off`, to `on`, and back.
    Both,
    /// What is written is readable, and what is encrypted already still
    /// opens (`off`).
    Off,
}

impl FromStr for EncryptionMode {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "on" => Ok(Self::On),
            "both" => Ok(Self::Both),
            "off" => Ok(Self::Off),
            _ => Err("expected `on`, `both` or `off`".to_owned()),
        }
    }
}

/// The accounts that `seed` makes. Nothing else reads it.
#[derive(Clone)]
pub struct SeedConfig {
    /// The password of each of them, the admin's among them
    /// (`SEED_PASSWORD`). It has no default: anyone could sign in with one,
    /// wherever `seed` had run.
    pub password: Option<String>,
}

/// Written by hand so the password never reaches the logs.
impl fmt::Debug for SeedConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SeedConfig")
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// The jobs module: where jobs wait for a worker, and how long dead ones
/// wait for an admin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobsConfig {
    pub queue: JobQueueConfig,
    /// How long a dead job is kept, unless an admin retries or deletes it
    /// first (`JOBS_DEAD_RETENTION_DAYS`, 90 days by default). One of a
    /// kind that is never swept is kept until an admin does.
    pub dead_retention: Duration,
}

/// Where jobs wait for a worker: `JOBS_QUEUE`. Dead jobs stay in the jobs
/// module's database, whatever the queue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JobQueueConfig {
    /// In the jobs module's database (`postgres`, the default).
    Postgres,
    /// In an SQS standard queue, or one of another service with its API,
    /// such as ElasticMQ or LocalStack (`sqs`). Credentials, the region and
    /// an endpoint other than AWS's (`AWS_ENDPOINT_URL_SQS`) are read as
    /// every AWS SDK reads them.
    Sqs { queue_url: String },
    /// In a quorum queue on RabbitMQ 4.4 or later (`rabbitmq`): `queue`
    /// (`JOBS_RABBITMQ_QUEUE`, `<program>-jobs` by default) on the broker at
    /// `broker` (`JOBS_RABBITMQ_URL`, `amqp://` or `amqps://`). The server
    /// declares the queue if it does not exist.
    RabbitMq { broker: Endpoint, queue: String },
}

/// The values `JOBS_QUEUE` takes.
#[derive(Debug, Clone, Copy)]
enum QueueKind {
    Postgres,
    Sqs,
    RabbitMq,
}

impl FromStr for QueueKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "postgres" => Ok(Self::Postgres),
            "sqs" => Ok(Self::Sqs),
            "rabbitmq" => Ok(Self::RabbitMq),
            _ => Err("expected `postgres`, `sqs` or `rabbitmq`".to_owned()),
        }
    }
}

/// The background workers: the one that runs the jobs the modules queue,
/// and the one that delivers the notification outbox. `work` runs
/// them, and so does `serve` unless told not to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkersConfig {
    /// Whether `serve` runs them beside the API (`APP_RUN_WORKERS`,
    /// `true` by default). Turn it off where `work` runs them apart,
    /// so that each can be scaled on its own.
    pub with_server: bool,
    /// How many jobs each instance runs at once (`JOBS_CONCURRENCY`, 8 by
    /// default).
    pub job_concurrency: NonZeroU32,
    /// The port on which `work` answers `GET /health/live` and
    /// `GET /health/ready`, on `APP_HOST` (`APP_HEALTH_PORT`). Unset, the
    /// default, it listens on nothing. `serve` answers its probes on
    /// `APP_PORT`, and ignores this.
    pub health_port: Option<u16>,
}

#[derive(Debug, Clone)]
pub struct HttpConfig {
    pub host: IpAddr,
    pub port: u16,
    /// Requests running longer than this get a 503.
    pub request_timeout: Duration,
    /// How long `serve` waits for a client to send a request's
    /// headers, in full, before it closes the connection
    /// (`APP_HEADER_READ_TIMEOUT_SECS`, 30 by default; `0` turns it off).
    /// It bounds a connection that sends its headers slowly, or not at all,
    /// which the per-request [`request_timeout`](Self::request_timeout) does
    /// not, since that starts only once a request has been read
    /// ([GHSA-xqv5-5mvh-x7qw]). It also bounds how long a kept-alive
    /// connection may sit idle between requests, so a value that is too
    /// small closes idle connections that clients would reuse.
    ///
    /// [GHSA-xqv5-5mvh-x7qw]: https://github.com/nilesuan/bento-rs/security/advisories/GHSA-xqv5-5mvh-x7qw
    pub header_read_timeout: Option<Duration>,
    /// How long `serve` waits for a client that takes nothing of its answer
    /// before it closes the connection (`APP_WRITE_TIMEOUT_SECS`, 60 by
    /// default; `0` turns it off). A client that reads slowly is served to
    /// the end, however long that takes, if it takes 256 KiB in that time,
    /// or about 2 MiB once it has read fast ([ADR 0147]). It is also how long
    /// a client has to take the end of its last answer.
    ///
    /// [ADR 0147]: ../../../docs/adr/0147-close-a-connection-whose-client-takes-nothing.md
    pub write_timeout: Option<Duration>,
    /// The most connections `serve` serves at once
    /// (`APP_MAX_CONNECTIONS`, 1024 by default): once it holds this many, it
    /// stops accepting new ones until one ends, so a flood of slow or idle
    /// connections cannot exhaust the process's memory or file descriptors.
    /// A deployment facing the internet without a proxy that limits
    /// connections may need a higher value, and 0.65 MiB of memory for each,
    /// beside the files that they carry ([ADR 0153]) and 64 MiB for large
    /// answers ([ADR 0154]). As many more, 128 at least and 512 at most, may
    /// wait to be accepted ([ADR 0163]).
    ///
    /// [ADR 0153]: ../../../docs/adr/0153-hold-little-of-what-the-server-has-not-read.md
    /// [ADR 0154]: ../../../docs/adr/0154-limit-what-large-answers-take.md
    /// [ADR 0163]: ../../../docs/adr/0163-let-a-burst-of-connections-wait-to-be-accepted.md
    pub max_connections: NonZeroUsize,
    /// How long `serve` goes on serving after it is told to stop,
    /// while `/health/ready` answers 503, so that load balancers stop
    /// sending it requests before it stops accepting them
    /// (`APP_SHUTDOWN_DELAY_SECS`, 0 by default; the image sets 5).
    pub shutdown_delay: Duration,
    /// The address of the web app. Links in emails point there, and the
    /// web app posts their tokens to the API.
    pub web_url: String,
    /// The address at which clients reach this server, an origin
    /// (`APP_PUBLIC_URL`): `https://api.example.com`. Behind a proxy, it is
    /// the proxy's. Always `https`, but on this machine: people type their
    /// passwords on the page at `/oauth/authorize`, and apps get tokens
    /// there. Unset, the default, the server does not know its own address,
    /// which only [`connected_apps`](BuiltinAuthConfig::connected_apps)
    /// needs.
    pub public_url: Option<String>,
    /// The header in which a trusted reverse proxy passes the client's
    /// address, such as `X-Forwarded-For`; the server reads the rightmost
    /// address, the one the proxy added. Unset, the client is the TCP peer,
    /// which is right only when nothing sits in front of the server.
    /// Policies test the result as `request:SourceIp`.
    pub client_ip_header: Option<String>,
    /// The web apps on other origins that may call the API from a browser
    /// (`APP_CORS_ALLOWED_ORIGINS`), each as browsers send it in `Origin`:
    /// `https://app.example.com`, `http://localhost:3000`. Empty, the
    /// default, CORS is off, and browsers refuse such calls.
    pub cors_allowed_origins: Vec<String>,
    /// The hosts that this server answers for (`APP_ALLOWED_HOSTS`), such as
    /// `api.example.com`, or `*.example.com` for every name under one. A
    /// request that names another host is refused, but for the health
    /// probes. Empty, the default, the server answers for any.
    pub allowed_hosts: Vec<AllowedHost>,
    /// Whether `GET /graphql` serves GraphiQL, the GraphQL IDE that runs in
    /// a browser (`APP_GRAPHIQL`, `false` by default; `.env.example` sets
    /// `true`). It reads the schema by introspection, so `serve` refuses it
    /// without [`graphql_introspection`](Self::graphql_introspection):
    /// see [`Config::check_graphiql`]. Off, `GET /graphql` answers 405.
    pub graphiql: bool,
    /// Whether GraphQL answers introspection, `__schema` and `__type`, and
    /// suggests names in the errors of a field or an argument it does not
    /// know (`APP_GRAPHQL_INTROSPECTION`, `false` by default;
    /// `.env.example` sets `true`). Off, `__schema` and `__type` answer
    /// `null`, and the errors suggest nothing: clients read the schema from
    /// `server/schema.graphql`.
    pub graphql_introspection: bool,
    /// Whether `GET /api/openapi.json` serves the REST API's OpenAPI
    /// document (`APP_OPENAPI`, `false` by default; `.env.example` sets
    /// `true`), as introspection serves GraphQL's schema. Off, it answers
    /// 404, as a path no route has: clients read the document from
    /// `server/openapi.json`.
    pub openapi: bool,
    /// How many requests a caller may make to the API (`APP_RATE_LIMIT_*`):
    /// none of them by default, which leaves every route unlimited.
    pub request_limits: RequestLimitsConfig,
}

/// How many requests to the API, REST and `POST /graphql`, one caller may
/// make in a window (ADR 0084): a signed-in user or service account, by
/// its id, and an anonymous caller, by its address (an IPv4 address, or an
/// IPv6 /64). The health probes are never counted. Past a limit, the
/// caller gets 429 until the window that started with its first request
/// ends. `0`, the default, turns a limit off, as behind a gateway that
/// limits requests already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RequestLimitsConfig {
    /// `APP_RATE_LIMIT_WINDOW_SECS`, 60 by default.
    pub window: Duration,
    /// Requests by one signed-in user or service account:
    /// `APP_RATE_LIMIT_PER_PRINCIPAL`, 0 (off) by default.
    pub per_principal: u32,
    /// Requests by anonymous callers from one address:
    /// `APP_RATE_LIMIT_PER_ADDRESS`, 0 (off) by default.
    pub per_address: u32,
}

impl Default for RequestLimitsConfig {
    /// The values `.env.example` gives: no limit.
    fn default() -> Self {
        Self {
            window: Duration::from_secs(60),
            per_principal: 0,
            per_address: 0,
        }
    }
}

impl HttpConfig {
    pub fn addr(&self) -> SocketAddr {
        SocketAddr::new(self.host, self.port)
    }
}

#[derive(Debug, Clone)]
pub struct DatabaseConfig {
    /// The central database (`DATABASE_URL`), and its replica
    /// (`DATABASE_READ_URL`) if it has one. Every module keeps its data
    /// there unless it has its own.
    pub central: Endpoints<DatabaseEndpoint>,
    /// Apply pending migrations when the server starts.
    pub run_migrations: bool,
    /// How long, after a signed-in caller writes, their reads go to the
    /// writers rather than the replicas, so that their next list shows what
    /// they wrote while the replicas catch up
    /// (`DATABASE_READ_YOUR_WRITES_SECS`, 5 seconds by default). Zero turns
    /// it off. Without a replica it changes nothing: see
    /// [`Resources::read_your_writes`](crate::resources::Resources::read_your_writes).
    pub read_your_writes: Duration,
}

/// The address of a database or cache server, and the variable that set it.
#[derive(Clone, PartialEq, Eq)]
pub struct Endpoint {
    pub url: String,
    /// Names the endpoint in errors and logs, which never show the URL:
    /// `FILES_DATABASE_URL`.
    pub variable: String,
}

impl Endpoint {
    fn new(variable: impl Into<String>, url: String) -> Self {
        Self {
            url,
            variable: variable.into(),
        }
    }
}

/// Written by hand so the URL, which usually holds a password, never reaches
/// the logs.
impl fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (<redacted>)", self.variable)
    }
}

/// A database, how large the pool of connections to it may grow, and how
/// many of them it keeps open. Each distinct URL has one pool, so a module
/// with its own database adds one, and a replica another. Two variables that
/// name one URL give it one size and one minimum
/// ([`ConfigError::PoolOfTwoSizes`], [`ConfigError::PoolOfTwoMinimums`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DatabaseEndpoint {
    pub endpoint: Endpoint,
    /// The most connections of its pool, at least 1.
    pub max_connections: NonZeroU32,
    /// The variable that says so, for errors: `FILES_DATABASE_MAX_CONNECTIONS`
    /// for `FILES_DATABASE_URL`, or, without it, `DATABASE_MAX_CONNECTIONS`;
    /// for a replica without a size of its own, that of its writer.
    pub sized_by: String,
    /// The connections that its pool keeps open while `serve` runs, where a
    /// variable sets them: `FILES_DATABASE_MIN_CONNECTIONS` for
    /// `FILES_DATABASE_URL`, or, without it, the one that its size would come
    /// from. `None` while none does: the pool then keeps all of them open
    /// ([`min_connections`](Self::min_connections), ADR 0136).
    pub minimum: Option<PoolMinimum>,
}

/// The connections that a pool keeps open, as a variable sets them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PoolMinimum {
    /// At most the pool's size; 0 keeps none open.
    pub connections: u32,
    /// The variable that says so, such as `DATABASE_MIN_CONNECTIONS`.
    pub set_by: String,
}

impl DatabaseEndpoint {
    /// How many connections its pool keeps open while `serve` runs:
    /// [`minimum`](Self::minimum), or else all that it may hold.
    pub fn min_connections(&self) -> u32 {
        self.minimum
            .as_ref()
            .map_or(self.max_connections.get(), |minimum| minimum.connections)
    }

    /// The minimum, and the variable that sets it, for errors.
    fn minimum_set_by(&self) -> String {
        match &self.minimum {
            Some(minimum) => format!("{} ({})", minimum.connections, minimum.set_by),
            None => format!("all {} ({})", self.max_connections, self.sized_by),
        }
    }
}

/// A server to write to, and one to read from that may lag behind it: a
/// replica. Without a replica, both are the writer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints<E = Endpoint> {
    pub writer: E,
    pub reader: E,
}

impl<E: Clone> Endpoints<E> {
    fn new(writer: E, reader: Option<E>) -> Self {
        Self {
            reader: reader.unwrap_or_else(|| writer.clone()),
            writer,
        }
    }

    /// A module's endpoints: its own writer, with its own reader or else
    /// that writer; or the central writer, with the module's own reader or
    /// else the central reader. `Err` holds a reader of the module's that
    /// has no writer to go with it.
    fn resolve(
        own_writer: Option<E>,
        own_reader: Option<E>,
        central: Option<&Self>,
    ) -> Result<Option<Self>, E> {
        match (own_writer, own_reader, central) {
            (Some(writer), reader, _) => Ok(Some(Self::new(writer, reader))),
            (None, Some(reader), Some(central)) => Ok(Some(Self {
                writer: central.writer.clone(),
                reader,
            })),
            (None, Some(reader), None) => Err(reader),
            (None, None, central) => Ok(central.cloned()),
        }
    }
}

/// Where one module keeps its data and its cache. Each comes from the
/// module's own variables, named after it (`FILES_DATABASE_URL`,
/// `FILES_DATABASE_READ_URL`, `FILES_CACHE_URL`, `FILES_CACHE_READ_URL`),
/// or else from the central ones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleConfig {
    pub database: Endpoints<DatabaseEndpoint>,
    /// `None` when there is no cache server: the module then caches in this
    /// process's memory.
    pub cache: Option<Endpoints>,
}

/// Used when `RUST_LOG` is not set. Postgres notices such as "schema already
/// exists, skipping" are hidden; they are expected on every startup.
pub const DEFAULT_LOG_FILTER: &str = "info,sqlx::postgres::notice=warn";

#[derive(Debug, Clone)]
pub struct LogConfig {
    /// An `EnvFilter` directive such as `info,tower_http=debug`.
    pub filter: String,
    pub format: LogFormat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    /// Human-readable, for local development.
    Pretty,
    /// One JSON object per line, for log aggregation.
    Json,
}

impl FromStr for LogFormat {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "pretty" => Ok(Self::Pretty),
            "json" => Ok(Self::Json),
            _ => Err("expected `pretty` or `json`".to_owned()),
        }
    }
}

/// Where traces, metrics, logs and errors go, besides the log on stdout
/// ([`LogConfig`]). Nothing leaves the process until it is configured.
/// docs/guides/observability.md has each backend's settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelemetryConfig {
    /// OpenTelemetry, which exports over OTLP/HTTP to a collector, an agent
    /// or any backend that takes OTLP. `None` while no signal is exported.
    pub otel: Option<OtelConfig>,
    /// Sentry, for errors and panics. `None` unless `SENTRY_DSN` is set.
    pub sentry: Option<SentryConfig>,
}

/// What OpenTelemetry exports, read from its standard variables.
///
/// A signal is exported once an endpoint is set for it, the shared
/// `OTEL_EXPORTER_OTLP_ENDPOINT` or its own
/// `OTEL_EXPORTER_OTLP_<SIGNAL>_ENDPOINT`, or once `OTEL_<SIGNAL>_EXPORTER`
/// is `otlp`, which without an endpoint means a collector on
/// `http://localhost:4318`. `OTEL_<SIGNAL>_EXPORTER=none` turns a signal
/// off, and `OTEL_SDK_DISABLED=true` all of them.
///
/// The OpenTelemetry SDK reads the rest itself: the endpoints, headers,
/// timeouts and compression, `OTEL_RESOURCE_ATTRIBUTES`, the sampler
/// (`OTEL_TRACES_SAMPLER`) and the batching and export intervals. The
/// server checks at startup the values that the SDK would otherwise ignore
/// or drop without a word: see [`OTLP_CHECKS`]. It checks the sampler too,
/// since the SDK would keep every trace in place of one it cannot read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OtelConfig {
    /// `OTEL_SERVICE_NAME`; unset, the binary's name.
    pub service_name: Option<String>,
    /// A span for each request, and for anything else the code traces.
    pub traces: bool,
    pub metrics: bool,
    /// The log's events, which also go to stdout.
    pub logs: bool,
    /// `OTEL_PROPAGATORS`: how a request names the trace it belongs to.
    pub propagators: Propagators,
}

/// The headers that carry a caller's trace into a request (`OTEL_PROPAGATORS`,
/// `tracecontext,baggage` by default). With `none`, every request starts
/// a trace of its own, whatever its caller sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Propagators {
    /// W3C Trace Context: `traceparent` and `tracestate`.
    pub trace_context: bool,
    /// W3C Baggage: `baggage`.
    pub baggage: bool,
}

/// Sentry: errors logged at `ERROR`, and panics, become Sentry issues, with
/// the warnings and information logged before them as breadcrumbs.
#[derive(Clone, PartialEq, Eq)]
pub struct SentryConfig {
    /// `SENTRY_DSN`: the project that events go to.
    pub dsn: String,
    /// `SENTRY_ENVIRONMENT`, such as `production` or `staging`.
    pub environment: Option<String>,
    /// `SENTRY_RELEASE`; unset, `<binary>@<version>`.
    pub release: Option<String>,
}

/// Written by hand so the DSN, which lets anyone send events to the
/// project, never reaches the logs.
impl fmt::Debug for SentryConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SentryConfig")
            .field("dsn", &"<redacted>")
            .field("environment", &self.environment)
            .field("release", &self.release)
            .finish()
    }
}

/// The OTLP settings that the server checks at startup, each with its
/// per-signal forms, because the SDK would otherwise ignore a bad value,
/// drop it, or fail only when it first exports.
pub const OTLP_CHECKS: &[(&str, OtlpCheck)] = &[
    ("OTEL_EXPORTER_OTLP_PROTOCOL", OtlpCheck::Protocol),
    ("OTEL_EXPORTER_OTLP_TRACES_PROTOCOL", OtlpCheck::Protocol),
    ("OTEL_EXPORTER_OTLP_METRICS_PROTOCOL", OtlpCheck::Protocol),
    ("OTEL_EXPORTER_OTLP_LOGS_PROTOCOL", OtlpCheck::Protocol),
    ("OTEL_EXPORTER_OTLP_HEADERS", OtlpCheck::Headers),
    ("OTEL_EXPORTER_OTLP_TRACES_HEADERS", OtlpCheck::Headers),
    ("OTEL_EXPORTER_OTLP_METRICS_HEADERS", OtlpCheck::Headers),
    ("OTEL_EXPORTER_OTLP_LOGS_HEADERS", OtlpCheck::Headers),
    ("OTEL_EXPORTER_OTLP_COMPRESSION", OtlpCheck::Compression),
    (
        "OTEL_EXPORTER_OTLP_TRACES_COMPRESSION",
        OtlpCheck::Compression,
    ),
    (
        "OTEL_EXPORTER_OTLP_METRICS_COMPRESSION",
        OtlpCheck::Compression,
    ),
    (
        "OTEL_EXPORTER_OTLP_LOGS_COMPRESSION",
        OtlpCheck::Compression,
    ),
    ("OTEL_EXPORTER_OTLP_TIMEOUT", OtlpCheck::Timeout),
    ("OTEL_EXPORTER_OTLP_TRACES_TIMEOUT", OtlpCheck::Timeout),
    ("OTEL_EXPORTER_OTLP_METRICS_TIMEOUT", OtlpCheck::Timeout),
    ("OTEL_EXPORTER_OTLP_LOGS_TIMEOUT", OtlpCheck::Timeout),
    (
        "OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE",
        OtlpCheck::Temporality,
    ),
];

/// What an OTLP setting must be.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OtlpCheck {
    /// `http/protobuf`, the only protocol built in.
    Protocol,
    /// `name=value` pairs, separated by commas, with percent-encoded values,
    /// as the SDK reads them. May hold a secret, so a bad value is not
    /// repeated.
    Headers,
    /// `gzip` or `none`.
    Compression,
    /// Milliseconds.
    Timeout,
    /// `cumulative`, `delta` or `lowmemory`.
    Temporality,
}

/// Who keeps the accounts, and signs the tokens that callers send
/// (`AUTH_PROVIDER`).
#[derive(Debug, Clone)]
pub enum AuthConfig {
    /// This server (`builtin`, the default): people sign up and in with a
    /// password, and it signs their access tokens.
    Builtin(BuiltinAuthConfig),
    /// An OpenID Connect identity provider (`oidc`): Firebase, Auth0,
    /// Amazon Cognito, Microsoft Entra ID, Okta, Keycloak and others.
    Oidc(OidcConfig),
}

#[derive(Clone)]
pub struct BuiltinAuthConfig {
    /// Signs access tokens: at least 32 bytes, secret, and the same on
    /// every instance. Changing it signs everyone out of their current
    /// access token (refresh tokens keep working), unless the secret it
    /// replaces is in `jwt_previous_secrets`. Every command that wires the
    /// modules needs it, and checks it then: the others, such as `migrate`,
    /// run without it, so that a migration job needs only the database.
    pub jwt_secret: Option<String>,
    /// Secrets that `jwt_secret` replaced, whose access tokens still work
    /// until they expire, though they sign no more
    /// (`AUTH_JWT_PREVIOUS_SECRETS`, separated by commas, with spaces
    /// around each ignored; none by default). Each is checked as
    /// `jwt_secret` is, and must not be it (ADR 0085).
    pub jwt_previous_secrets: Vec<String>,
    /// What the counts of the limits on attempts are kept by
    /// (`AUTH_ATTEMPTS_KEY`): at least 32 bytes, secret, and the same on
    /// every instance. Unset, they are kept by `jwt_secret`, and a new
    /// secret starts every count again (ADR 0085).
    pub attempts_key: Option<String>,
    /// The `iss` claim of access tokens.
    pub jwt_issuer: String,
    pub access_token_ttl: Duration,
    /// How long a session lasts without being used.
    pub refresh_token_ttl: Duration,
    /// How long a refresh token, an email link's token or a client secret
    /// is kept once it stopped working (`AUTH_TOKEN_RETENTION_DAYS`, 30
    /// days by default).
    pub token_retention: Duration,
    /// The hosts whose apps, such as an AI app, may ask people to let them
    /// into their accounts: `claude.ai`, or `*` for any host
    /// (`AUTH_CONNECTED_APPS`, separated by commas). Empty, the default, no
    /// app may, and neither the page that they ask on nor what leads to it
    /// is there (ADR 0165). Set, it needs
    /// [`public_url`](HttpConfig::public_url).
    pub connected_apps: Vec<String>,
    /// How often the account flows and the token endpoint may be tried.
    pub limits: AttemptLimitsConfig,
}

impl BuiltinAuthConfig {
    /// Whether any flow counts attempts on the identity module's cache
    /// server. None does with every one of [`limits`](Self::limits) at `0`,
    /// or with only the one on looking apps up left while no app may ask:
    /// then nothing runs the script that counts them.
    pub fn counts_attempts(&self) -> bool {
        let mut limits = self.limits;
        if self.connected_apps.is_empty() {
            limits.connect_app_per_address = 0;
        }
        limits.any_is_on()
    }
}

/// Written by hand so the secret never reaches the logs.
impl fmt::Debug for BuiltinAuthConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let previous = self.jwt_previous_secrets.len();
        f.debug_struct("BuiltinAuthConfig")
            .field("jwt_secret", &"<redacted>")
            .field(
                "jwt_previous_secrets",
                &format_args!("[<redacted>; {previous}]"),
            )
            .field(
                "attempts_key",
                &self.attempts_key.as_ref().map(|_| "<redacted>"),
            )
            .field("jwt_issuer", &self.jwt_issuer)
            .field("access_token_ttl", &self.access_token_ttl)
            .field("refresh_token_ttl", &self.refresh_token_ttl)
            .field("token_retention", &self.token_retention)
            .field("connected_apps", &self.connected_apps)
            .field("limits", &self.limits)
            .finish()
    }
}

/// How often each flow that checks or hashes a password, sends an email,
/// looks up a client secret or reads what an app says of itself may be tried
/// in a window, from one address (an IPv4 address, or an IPv6 /64) and at
/// one account (ADR 0038). Past a limit, the caller gets 429 until the
/// window that started with its first attempt ends. `0` turns a limit off,
/// as behind a gateway that limits addresses already.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AttemptLimitsConfig {
    /// `AUTH_LIMIT_WINDOW_SECS`, 900 (15 minutes) by default.
    pub window: Duration,
    /// Sign-ins from one address: `AUTH_LIMIT_SIGN_IN_PER_ADDRESS`, 50.
    pub sign_in_per_address: u32,
    /// Sign-ins at one email, known or not, from anywhere:
    /// `AUTH_LIMIT_SIGN_IN_PER_EMAIL`, 10.
    pub sign_in_per_email: u32,
    /// Sign-ups from one address: `AUTH_LIMIT_SIGN_UP_PER_ADDRESS`, 20.
    pub sign_up_per_address: u32,
    /// Password-reset requests from one address:
    /// `AUTH_LIMIT_PASSWORD_RESET_PER_ADDRESS`, 10.
    pub password_reset_per_address: u32,
    /// Password-reset requests for one email, from anywhere:
    /// `AUTH_LIMIT_PASSWORD_RESET_PER_EMAIL`, 3.
    pub password_reset_per_email: u32,
    /// Changes of a password by signed-in users from one address:
    /// `AUTH_LIMIT_PASSWORD_CHANGE_PER_ADDRESS`, 50.
    pub password_change_per_address: u32,
    /// Changes of one user's password, whose current one each must give, and,
    /// counted apart, new passwords tried with their reset links:
    /// `AUTH_LIMIT_PASSWORD_CHANGE_PER_USER`, 10.
    pub password_change_per_user: u32,
    /// New verification links asked for from one address:
    /// `AUTH_LIMIT_VERIFICATION_PER_ADDRESS`, 10.
    pub verification_per_address: u32,
    /// New verification links asked for by one user:
    /// `AUTH_LIMIT_VERIFICATION_PER_USER`, 3.
    pub verification_per_user: u32,
    /// Token requests at `POST /api/v1/auth/token` from one address:
    /// `AUTH_LIMIT_TOKEN_PER_ADDRESS`, 300.
    pub token_per_address: u32,
    /// Apps looked up from one address, for the page that asks a person to
    /// let one in: `AUTH_LIMIT_CONNECT_APP_PER_ADDRESS`, 50.
    pub connect_app_per_address: u32,
}

impl Default for AttemptLimitsConfig {
    /// The values `.env.example` gives.
    fn default() -> Self {
        Self {
            window: Duration::from_secs(900),
            sign_in_per_address: 50,
            sign_in_per_email: 10,
            sign_up_per_address: 20,
            password_reset_per_address: 10,
            password_reset_per_email: 3,
            password_change_per_address: 50,
            password_change_per_user: 10,
            verification_per_address: 10,
            verification_per_user: 3,
            token_per_address: 300,
            connect_app_per_address: 50,
        }
    }
}

impl AttemptLimitsConfig {
    /// Whether any limit is on.
    fn any_is_on(&self) -> bool {
        // Every field named, so that a new limit is counted here too.
        let Self {
            window: _,
            sign_in_per_address,
            sign_in_per_email,
            sign_up_per_address,
            password_reset_per_address,
            password_reset_per_email,
            password_change_per_address,
            password_change_per_user,
            verification_per_address,
            verification_per_user,
            token_per_address,
            connect_app_per_address,
        } = *self;
        [
            sign_in_per_address,
            sign_in_per_email,
            sign_up_per_address,
            password_reset_per_address,
            password_reset_per_email,
            password_change_per_address,
            password_change_per_user,
            verification_per_address,
            verification_per_user,
            token_per_address,
            connect_app_per_address,
        ]
        .into_iter()
        .any(|count| count > 0)
    }
}

/// The identity provider, and which claims of its tokens to read. Nothing
/// here is secret: the provider's keys are public.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcConfig {
    /// The provider, exactly as its tokens' `iss` says (`AUTH_OIDC_ISSUER`).
    pub issuer: String,
    /// This API, as the provider knows it: what a token's audience must
    /// hold (`AUTH_OIDC_AUDIENCE`).
    pub audience: String,
    /// `AUTH_OIDC_AUDIENCE_CLAIM`: `aud`, or `client_id` for Cognito's
    /// access tokens.
    pub audience_claim: String,
    /// `AUTH_OIDC_SUBJECT_CLAIM`: `sub`, or `uid` (Okta), `oid` (Entra ID).
    pub subject_claim: String,
    /// `AUTH_OIDC_EMAIL_CLAIM`: `email`.
    pub email_claim: String,
    /// `AUTH_OIDC_EMAIL_VERIFIED_CLAIM`: `email_verified`.
    pub email_verified_claim: String,
    /// `AUTH_OIDC_EMAIL_ALWAYS_VERIFIED`: `false`. `true` says that the
    /// provider confirms every address it puts in a token, so a token
    /// without the email verified claim counts as confirmed. By default
    /// such a token is refused, as one whose claim is `false` always is.
    pub email_always_verified: bool,
    /// `AUTH_OIDC_NAME_CLAIM`: `name`.
    pub name_claim: String,
    /// Where the provider's keys are (`AUTH_OIDC_JWKS_URL`), for one without
    /// a discovery document.
    pub jwks_url: Option<String>,
    /// The claim that a token must have for its user to come in
    /// (`AUTH_OIDC_REQUIRED_CLAIM`). `None`, the default, lets in everyone
    /// with a good token.
    pub required_claim: Option<RequiredClaimConfig>,
}

/// `AUTH_OIDC_REQUIRED_CLAIM`, such as `tenant=employees`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequiredClaimConfig {
    /// What is before the first `=`.
    pub claim: String,
    /// What is after it, other `=` included.
    pub value: String,
}

#[derive(Debug, Clone, Copy)]
enum AuthProvider {
    Builtin,
    Oidc,
}

impl FromStr for AuthProvider {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "builtin" => Ok(Self::Builtin),
            "oidc" => Ok(Self::Oidc),
            _ => Err("expected `builtin` or `oidc`".to_owned()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct MailConfig {
    /// How email leaves the server (`MAIL_TRANSPORT`).
    pub transport: MailTransport,
    /// The sender, such as `Shop <no-reply@shop.example>` (`MAIL_FROM`).
    pub from: String,
    /// How long an email is kept once it was sent or given up on
    /// (`MAIL_RETENTION_DAYS`, 30 days by default).
    pub retention: Duration,
}

/// How email leaves the server (`MAIL_TRANSPORT`).
#[derive(Clone, PartialEq, Eq)]
pub enum MailTransport {
    /// Through an SMTP server (`smtp`, the default): Mailpit in
    /// development, or any provider's relay.
    Smtp {
        /// `MAIL_SMTP_URL`: `smtp://host:port` for a local server such as
        /// Mailpit; `smtps://user:password@host:465` or
        /// `smtp://user:password@host:587?tls=required` for a provider.
        url: String,
    },
    /// Through Amazon SES's API v2 (`ses`), with the AWS SDK's credentials.
    Ses(MailSesConfig),
    /// Through an email provider's HTTP API: `mailgun`, `mailchimp`,
    /// `sendgrid`, `postmark` or `resend`.
    Api(MailApiConfig),
    /// Not sent: the log gets each email's recipient and subject, never its
    /// body (`log`). Development only.
    Log,
}

/// Written by hand so the SMTP URL, which may hold a password, never
/// reaches the logs.
impl fmt::Debug for MailTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Smtp { .. } => f.debug_struct("Smtp").field("url", &"<redacted>").finish(),
            Self::Ses(ses) => f.debug_tuple("Ses").field(ses).finish(),
            Self::Api(api) => f.debug_tuple("Api").field(api).finish(),
            Self::Log => f.write_str("Log"),
        }
    }
}

/// Amazon SES's API v2. It holds no secret: requests are signed with the
/// credentials that every AWS SDK finds, in `AWS_ACCESS_KEY_ID` and
/// `AWS_SECRET_ACCESS_KEY`, a profile, or the instance, task or pod role.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MailSesConfig {
    /// `MAIL_SES_REGION`: the region to send from, if not the AWS SDK's
    /// (`AWS_REGION`).
    pub region: Option<String>,
    /// `MAIL_SES_CONFIGURATION_SET`: the configuration set to send each
    /// email with, if not the sending identity's default.
    pub configuration_set: Option<String>,
}

/// An email provider's HTTP API, and how to call it.
#[derive(Clone, PartialEq, Eq)]
pub struct MailApiConfig {
    pub provider: MailProvider,
    /// `MAIL_API_KEY`: the provider's API key, or Postmark's server token.
    pub api_key: String,
    /// `MAIL_API_URL`: where the API is, if not at its usual address: a
    /// region, such as `https://api.eu.mailgun.net`, or a server for tests.
    pub api_url: Option<String>,
}

/// Written by hand so neither the API key nor the URL reaches the logs.
impl fmt::Debug for MailApiConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MailApiConfig")
            .field("provider", &self.provider)
            .field("api_key", &"<redacted>")
            .field("api_url", &"<redacted>")
            .finish()
    }
}

/// The email providers whose HTTP API the server can call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MailProvider {
    /// Mailgun, sending from `MAIL_MAILGUN_DOMAIN`.
    Mailgun {
        domain: String,
    },
    /// Mailchimp Transactional, formerly Mandrill.
    Mailchimp,
    SendGrid,
    /// Postmark, through the message stream `MAIL_POSTMARK_STREAM`
    /// (`outbound`, the transactional stream, by default).
    Postmark {
        message_stream: String,
    },
    Resend,
}

/// What `MAIL_TRANSPORT` names.
#[derive(Debug, Clone, Copy)]
enum TransportKind {
    Smtp,
    Ses,
    Mailgun,
    Mailchimp,
    SendGrid,
    Postmark,
    Resend,
    Log,
}

impl FromStr for TransportKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value.to_ascii_lowercase().as_str() {
            "smtp" => Ok(Self::Smtp),
            "ses" => Ok(Self::Ses),
            "mailgun" => Ok(Self::Mailgun),
            "mailchimp" => Ok(Self::Mailchimp),
            "sendgrid" => Ok(Self::SendGrid),
            "postmark" => Ok(Self::Postmark),
            "resend" => Ok(Self::Resend),
            "log" => Ok(Self::Log),
            _ => Err(
                "expected `smtp`, `ses`, `mailgun`, `mailchimp`, `sendgrid`, `postmark`, \
                 `resend` or `log`"
                    .to_owned(),
            ),
        }
    }
}

/// The largest `FILES_MAX_BYTES`: 2,147,483,647 bytes, 2 GiB less one, the
/// largest `Int` that GraphQL allows (32 bits), so that a file's
/// `sizeBytes` can always be sent.
pub const MAX_FILES_MAX_BYTES: usize = i32::MAX as usize;

/// The files module: where uploads are kept, how large they may be, and how
/// many files the process carries at once. It is no part of [`Config`],
/// since a process that does not run the module needs none of it (ADR 0170).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesConfig {
    pub storage: FileStorage,
    /// The largest upload accepted, in bytes, at most
    /// [`MAX_FILES_MAX_BYTES`].
    pub max_bytes: usize,
    /// How many uploads the process carries at once (`FILES_MAX_UPLOADS`, 24
    /// by default), and one caller a quarter of them. Each takes up to 13 MiB
    /// of memory with S3, whatever its size, and less with a directory.
    pub max_uploads: NonZeroUsize,
    /// How many downloads the process carries at once
    /// (`FILES_MAX_DOWNLOADS`, 128 by default), and one caller a quarter of
    /// them. Each takes up to 1 MiB of memory, whatever its size.
    pub max_downloads: NonZeroUsize,
}

impl FilesConfig {
    /// Reads them from the process environment.
    pub fn from_env() -> Result<Self, ConfigError> {
        from_process(|lookup| Self::from_lookup(lookup))
    }

    /// Reads them through `lookup`, as [`Config::from_lookup`] does.
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let env = Env(lookup);
        Ok(Self {
            storage: match env.parse_or("FILES_STORAGE", "local")? {
                StorageKind::Local => FileStorage::Local {
                    dir: env.parse_or("FILES_LOCAL_DIR", "data/files")?,
                },
                StorageKind::S3 => FileStorage::S3(S3Config {
                    bucket: env.required("FILES_S3_BUCKET")?,
                    prefix: env.optional("FILES_S3_PREFIX").unwrap_or_default(),
                    endpoint: env.optional("FILES_S3_ENDPOINT"),
                }),
            },
            max_bytes: env.files_max_bytes()?,
            max_uploads: env.at_once("FILES_MAX_UPLOADS", "24")?,
            max_downloads: env.at_once("FILES_MAX_DOWNLOADS", "128")?,
        })
    }
}

/// Where uploaded files are kept: `FILES_STORAGE`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileStorage {
    /// In a directory on this machine (`local`). With more than one
    /// instance, it must be a directory they all share.
    Local { dir: PathBuf },
    /// In an S3 bucket, or one of another service with the same API (`s3`).
    S3(S3Config),
}

/// Credentials and the region are not here: they come from the standard
/// AWS environment variables, or from the instance, task or pod role.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct S3Config {
    pub bucket: String,
    /// Put in front of every key, such as `uploads/`. Empty by default.
    pub prefix: String,
    /// A service other than AWS, such as S3Mock, MinIO, Garage or R2:
    /// `http://localhost:9090`. Unset for AWS itself.
    pub endpoint: Option<String>,
}

/// The values `FILES_STORAGE` takes.
#[derive(Debug, Clone, Copy)]
enum StorageKind {
    Local,
    S3,
}

impl FromStr for StorageKind {
    type Err = String;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "local" => Ok(Self::Local),
            "s3" => Ok(Self::S3),
            _ => Err("expected `local` or `s3`".to_owned()),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("missing required environment variable {0}")]
    Missing(&'static str),
    /// As good as unset, it would mean the default, and nothing would say so
    /// ([`from_process`]).
    #[error("the value of {0} is not UTF-8")]
    NotUtf8(String),
    #[error("{reader} is set, but not {writer}: a cache's replica needs the cache it copies")]
    ReaderWithoutWriter { reader: String, writer: String },
    /// Holds what both names begin with, such as `FILES_DATABASE`.
    #[error("{0}_MAX_CONNECTIONS is set, but not {0}_URL, the database whose pool it sizes")]
    PoolWithoutDatabase(String),
    /// Each distinct URL has one pool (ADR 0113), which can have only one
    /// size.
    #[error(
        "{one}_URL and {other}_URL name one database, which has one pool, with two sizes: {size} \
         and {other_size}. Set {one}_MAX_CONNECTIONS and {other}_MAX_CONNECTIONS to one number"
    )]
    PoolOfTwoSizes {
        one: String,
        size: String,
        other: String,
        other_size: String,
    },
    /// Holds what both names begin with, such as `FILES_DATABASE`.
    #[error(
        "{0}_MIN_CONNECTIONS is set, but not {0}_URL, the database that it keeps connections \
         open to"
    )]
    MinimumWithoutDatabase(String),
    /// As [`PoolOfTwoSizes`](Self::PoolOfTwoSizes), for the connections that
    /// the pool keeps open.
    #[error(
        "{one}_URL and {other}_URL name one database, which has one pool, with two minimums: \
         {minimum} and {other_minimum}. Set {one}_MIN_CONNECTIONS and {other}_MIN_CONNECTIONS to \
         one number"
    )]
    PoolOfTwoMinimums {
        one: String,
        minimum: String,
        other: String,
        other_minimum: String,
    },
    /// A pool cannot keep open more connections than it may hold.
    #[error(
        "{pool}_URL's pool may hold {size} connections, and would keep {minimum} open. Set \
         {pool}_MIN_CONNECTIONS to at most its size"
    )]
    MinimumAboveSize {
        pool: String,
        size: String,
        minimum: String,
    },
    /// As [`Invalid`](Self::Invalid), for a variable that a module may have
    /// given its name.
    #[error("invalid value {value:?} for {name}: {reason}")]
    InvalidPoolSize {
        name: String,
        value: String,
        reason: String,
    },
    #[error(
        "AUTH_CONNECTED_APPS is set, but not APP_PUBLIC_URL: the apps that it names must be told \
         where people let them in, at the address at which clients reach this server, such as \
         https://api.example.com"
    )]
    ConnectedAppsWithoutPublicUrl,
    #[error(
        "AUTH_CONNECTED_APPS is set, but AUTH_PROVIDER is `oidc`: people let apps into the \
         accounts that this server keeps, and an identity provider has pages of its own for \
         that. Unset one of the two"
    )]
    ConnectedAppsBehindProvider,
    #[error("invalid value {value:?} for {name}: {reason}")]
    Invalid {
        name: &'static str,
        value: String,
        reason: String,
    },
    /// An invalid value that may hold a secret, so it is not repeated.
    #[error("invalid value for {name} (not shown, as it may hold a secret): {reason}")]
    InvalidSecret { name: &'static str, reason: String },
    /// GraphiQL on, and introspection off: see [`Config::check_graphiql`].
    #[error(
        "APP_GRAPHIQL is true, but APP_GRAPHQL_INTROSPECTION is not: GraphiQL reads the schema \
         by introspection. Set APP_GRAPHQL_INTROSPECTION=true too, or APP_GRAPHIQL=false"
    )]
    GraphiqlWithoutIntrospection,
    /// Holds the variable that is `true`.
    #[error(
        "{0} is true, but GraphQL is off: turn it on with APP_GRAPHQL=true, or `graphql = true` \
         under [apis] in app.toml, or set {0}=false"
    )]
    WithoutGraphql(&'static str),
}

impl ConfigError {
    /// The same, without an invalid value: for a variable that may hold a
    /// secret by mistake.
    fn unshown(self) -> Self {
        match self {
            Self::Invalid { name, reason, .. } => Self::InvalidSecret { name, reason },
            other => other,
        }
    }
}

/// A setting that the server accepts, though it would put a secret on the
/// network in clear, to a host off this machine, or let someone there read
/// one: see [`Config::sent_in_clear`]. It shows its variable, never its
/// value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentInClear {
    /// The variable, such as `FILES_CACHE_URL`.
    pub variable: String,
    /// What the network would see or could change, and what to use instead.
    pub why: &'static str,
}

impl fmt::Display for SentInClear {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.variable, self.why)
    }
}

impl Config {
    /// Reads the configuration of `program` from the process environment,
    /// with the database and cache of each of `modules`, which are module
    /// names such as `files`. Two settings are named after the program
    /// unless they are set: `AUTH_JWT_ISSUER` and `JOBS_RABBITMQ_QUEUE`.
    pub fn from_env(program: &str, modules: &[&str]) -> Result<Self, ConfigError> {
        from_process(|lookup| Self::from_lookup(program, modules, lookup))
    }

    /// Reads the configuration through `lookup`, which returns the value of
    /// a variable if it is set. Lets tests avoid touching the real environment.
    pub fn from_lookup(
        program: &str,
        modules: &[&str],
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        let env = Env(lookup);
        let writer = DatabaseEndpoint {
            endpoint: Endpoint::new("DATABASE_URL", env.required("DATABASE_URL")?),
            max_connections: env.parse_or("DATABASE_MAX_CONNECTIONS", "10")?,
            sized_by: "DATABASE_MAX_CONNECTIONS".to_owned(),
            minimum: env.pool_minimum("DATABASE_MIN_CONNECTIONS")?,
        };
        let reader = env.database("DATABASE_READ", &writer)?;
        let database = Endpoints::new(writer, reader);
        let cache = Endpoints::resolve(
            env.endpoint("CACHE_URL"),
            env.endpoint("CACHE_READ_URL"),
            None,
        )
        .map_err(|reader| ConfigError::ReaderWithoutWriter {
            reader: reader.variable,
            writer: "CACHE_URL".to_owned(),
        })?;
        let modules = modules
            .iter()
            .map(|module| {
                let config = env.module(module, &database, cache.as_ref())?;
                Ok(((*module).to_owned(), config))
            })
            .collect::<Result<_, ConfigError>>()?;
        let config = Self {
            http: HttpConfig {
                host: env.parse_or("APP_HOST", "127.0.0.1")?,
                port: env.parse_or("APP_PORT", "8080")?,
                request_timeout: Duration::from_secs(
                    env.parse_or("APP_REQUEST_TIMEOUT_SECS", "30")?,
                ),
                header_read_timeout: env.seconds_or_off("APP_HEADER_READ_TIMEOUT_SECS", "30")?,
                write_timeout: env.seconds_or_off("APP_WRITE_TIMEOUT_SECS", "60")?,
                max_connections: env.at_once("APP_MAX_CONNECTIONS", "1024")?,
                shutdown_delay: Duration::from_secs(env.parse_or("APP_SHUTDOWN_DELAY_SECS", "0")?),
                web_url: env.parse_or("APP_WEB_URL", "http://localhost:3000")?,
                public_url: env.public_url()?,
                client_ip_header: env.optional("APP_CLIENT_IP_HEADER"),
                cors_allowed_origins: env.origins("APP_CORS_ALLOWED_ORIGINS")?,
                allowed_hosts: env.hosts("APP_ALLOWED_HOSTS")?,
                graphiql: env.parse_or("APP_GRAPHIQL", "false")?,
                graphql_introspection: env.parse_or("APP_GRAPHQL_INTROSPECTION", "false")?,
                openapi: env.parse_or("APP_OPENAPI", "false")?,
                request_limits: env.request_limits()?,
            },
            database: DatabaseConfig {
                central: database,
                run_migrations: env.parse_or("DATABASE_RUN_MIGRATIONS", "true")?,
                read_your_writes: Duration::from_secs(
                    env.parse_or("DATABASE_READ_YOUR_WRITES_SECS", "5")?,
                ),
            },
            cache,
            modules,
            log: LogConfig {
                filter: env.parse_or("RUST_LOG", DEFAULT_LOG_FILTER)?,
                format: env.parse_or("LOG_FORMAT", "pretty")?,
            },
            telemetry: TelemetryConfig {
                otel: env.otel()?,
                sentry: match env.optional("SENTRY_DSN") {
                    None => None,
                    Some(dsn) => Some(SentryConfig {
                        dsn: sentry_dsn(dsn)?,
                        environment: env.optional("SENTRY_ENVIRONMENT"),
                        release: env.optional("SENTRY_RELEASE"),
                    }),
                },
            },
            encryption: EncryptionConfig {
                // Its name is the root key's without the end, so the key may
                // have been put here.
                mode: env
                    .parse_or("APP_ENCRYPTION", "on")
                    .map_err(ConfigError::unshown)?,
                key: env.optional("APP_ENCRYPTION_KEY"),
                previous_keys: env.list("APP_ENCRYPTION_PREVIOUS_KEYS"),
            },
            admins: env.ids("ACCESS_ADMINS")?,
            auth: match env.parse_or("AUTH_PROVIDER", "builtin")? {
                AuthProvider::Builtin => AuthConfig::Builtin(BuiltinAuthConfig {
                    jwt_secret: env.optional("AUTH_JWT_SECRET"),
                    jwt_previous_secrets: env.list("AUTH_JWT_PREVIOUS_SECRETS"),
                    attempts_key: env.optional("AUTH_ATTEMPTS_KEY"),
                    jwt_issuer: env.parse_or("AUTH_JWT_ISSUER", program)?,
                    access_token_ttl: Duration::from_secs(
                        env.parse_or("AUTH_ACCESS_TOKEN_TTL_SECS", "900")?,
                    ),
                    refresh_token_ttl: Duration::from_secs(
                        env.parse_or("AUTH_REFRESH_TOKEN_TTL_SECS", "2592000")?,
                    ),
                    token_retention: env.days("AUTH_TOKEN_RETENTION_DAYS", "30")?,
                    connected_apps: env.list("AUTH_CONNECTED_APPS"),
                    limits: env.attempt_limits()?,
                }),
                AuthProvider::Oidc => AuthConfig::Oidc(OidcConfig {
                    issuer: env.non_blank("AUTH_OIDC_ISSUER")?,
                    audience: env.non_blank("AUTH_OIDC_AUDIENCE")?,
                    audience_claim: env.optional_or("AUTH_OIDC_AUDIENCE_CLAIM", "aud"),
                    subject_claim: env.optional_or("AUTH_OIDC_SUBJECT_CLAIM", "sub"),
                    email_claim: env.optional_or("AUTH_OIDC_EMAIL_CLAIM", "email"),
                    email_verified_claim: env
                        .optional_or("AUTH_OIDC_EMAIL_VERIFIED_CLAIM", "email_verified"),
                    email_always_verified: env.flag("AUTH_OIDC_EMAIL_ALWAYS_VERIFIED")?,
                    name_claim: env.optional_or("AUTH_OIDC_NAME_CLAIM", "name"),
                    jwks_url: env.optional("AUTH_OIDC_JWKS_URL"),
                    required_claim: env.required_claim("AUTH_OIDC_REQUIRED_CLAIM")?,
                }),
            },
            mail: MailConfig {
                transport: match env.parse_or("MAIL_TRANSPORT", "smtp")? {
                    TransportKind::Smtp => MailTransport::Smtp {
                        url: env.smtp_url()?,
                    },
                    TransportKind::Ses => MailTransport::Ses(MailSesConfig {
                        region: env.optional("MAIL_SES_REGION"),
                        configuration_set: env.optional("MAIL_SES_CONFIGURATION_SET"),
                    }),
                    TransportKind::Mailgun => env.mail_api(MailProvider::Mailgun {
                        domain: env.non_blank("MAIL_MAILGUN_DOMAIN")?,
                    })?,
                    TransportKind::Mailchimp => env.mail_api(MailProvider::Mailchimp)?,
                    TransportKind::SendGrid => env.mail_api(MailProvider::SendGrid)?,
                    TransportKind::Postmark => env.mail_api(MailProvider::Postmark {
                        message_stream: env.optional_or("MAIL_POSTMARK_STREAM", "outbound"),
                    })?,
                    TransportKind::Resend => env.mail_api(MailProvider::Resend)?,
                    TransportKind::Log => MailTransport::Log,
                },
                from: env.parse_or("MAIL_FROM", "no-reply@example.com")?,
                retention: env.days("MAIL_RETENTION_DAYS", "30")?,
            },
            jobs: JobsConfig {
                queue: match env.parse_or("JOBS_QUEUE", "postgres")? {
                    QueueKind::Postgres => JobQueueConfig::Postgres,
                    QueueKind::Sqs => JobQueueConfig::Sqs {
                        queue_url: env.sqs_queue_url()?,
                    },
                    QueueKind::RabbitMq => JobQueueConfig::RabbitMq {
                        broker: env.rabbitmq_url()?,
                        queue: env.optional_or("JOBS_RABBITMQ_QUEUE", &format!("{program}-jobs")),
                    },
                },
                dead_retention: env.days("JOBS_DEAD_RETENTION_DAYS", "90")?,
            },
            workers: WorkersConfig {
                with_server: env.parse_or("APP_RUN_WORKERS", "true")?,
                job_concurrency: env.parse_or("JOBS_CONCURRENCY", "8")?,
                health_port: env
                    .parse_optional::<NonZeroU16>("APP_HEALTH_PORT")?
                    .map(NonZeroU16::get),
            },
            seed: SeedConfig {
                password: env.optional("SEED_PASSWORD"),
            },
        };
        config.check_pool_sizes()?;
        env.check_connected_apps(&config)?;
        Ok(config)
    }

    /// Refuses a pool that would keep open more connections than it may
    /// hold, and two variables that name one database, and give its one pool
    /// two sizes, or two minimums.
    fn check_pool_sizes(&self) -> Result<(), ConfigError> {
        let name = |database: &DatabaseEndpoint| {
            let variable = &database.endpoint.variable;
            variable.trim_end_matches("_URL").to_owned()
        };
        let size = |database: &DatabaseEndpoint| {
            format!("{} ({})", database.max_connections, database.sized_by)
        };
        let mut pools: Vec<&DatabaseEndpoint> = Vec::new();
        for database in self.named_databases() {
            if database.min_connections() > database.max_connections.get() {
                return Err(ConfigError::MinimumAboveSize {
                    pool: name(database),
                    size: size(database),
                    minimum: database.minimum_set_by(),
                });
            }
            let known = pools
                .iter()
                .find(|known| known.endpoint.url == database.endpoint.url);
            match known {
                None => pools.push(database),
                Some(known) if known.max_connections != database.max_connections => {
                    return Err(ConfigError::PoolOfTwoSizes {
                        one: name(known),
                        size: size(known),
                        other: name(database),
                        other_size: size(database),
                    });
                }
                Some(known) if known.min_connections() != database.min_connections() => {
                    return Err(ConfigError::PoolOfTwoMinimums {
                        one: name(known),
                        minimum: known.minimum_set_by(),
                        other: name(database),
                        other_minimum: database.minimum_set_by(),
                    });
                }
                Some(_) => {}
            }
        }
        Ok(())
    }

    /// Each database that a variable names: the central ones first, whether
    /// or not a module uses them, then the modules', by the alphabet. One may
    /// come several times.
    fn named_databases(&self) -> Vec<&DatabaseEndpoint> {
        let mut own: Vec<_> = self.used_databases().collect();
        own.sort_by(|one, other| one.endpoint.variable.cmp(&other.endpoint.variable));
        let central = [&self.database.central.writer, &self.database.central.reader];
        central.into_iter().chain(own).collect()
    }

    /// The writer and the reader of each module.
    fn used_databases(&self) -> impl Iterator<Item = &DatabaseEndpoint> {
        self.modules
            .values()
            .flat_map(|module| [&module.database.writer, &module.database.reader])
    }

    /// Whether callers' windows of read-your-writes are kept: where a module
    /// reads from a replica, unless `DATABASE_READ_YOUR_WRITES_SECS` is 0.
    /// They are kept on the central cache's writer, if there is one, so the
    /// server then connects to it even where every module has a cache of its
    /// own.
    pub fn keeps_read_your_writes(&self) -> bool {
        let replica = self
            .modules
            .values()
            .map(|module| &module.database)
            .any(|database| database.reader.endpoint.url != database.writer.endpoint.url);
        replica && !self.database.read_your_writes.is_zero()
    }

    /// Each database that a module uses, once, however many variables name
    /// its URL: it has one pool, whatever they are. The variable given names
    /// that pool in errors and in metrics: the central one where several
    /// name the URL, or else the first of them by the alphabet (ADR 0113).
    /// They come in the same order.
    pub fn databases(&self) -> Vec<&DatabaseEndpoint> {
        let mut databases: Vec<&DatabaseEndpoint> = Vec::new();
        for named in self.named_databases() {
            let is = |other: &DatabaseEndpoint| other.endpoint.url == named.endpoint.url;
            if self.used_databases().any(is) && !databases.iter().copied().any(is) {
                databases.push(named);
            }
        }
        databases
    }

    /// The settings that would put a secret on the network in clear, to a
    /// host off this machine, or let someone on the way read one, each named
    /// once, in the order of their names:
    /// the URL of each cache server that a module uses, or that keeps
    /// callers' windows of read-your-writes, when it is
    /// `redis://` or `valkey://` and holds a password, which then goes with
    /// every entry; and `APP_WEB_URL` when it is `http`, since whoever is on
    /// the way can then change the page that a link in an email opens, and
    /// have it send them the link's token. `unix://`, `redis+unix://` and
    /// `valkey+unix://` name sockets, on this machine. The server warns of
    /// these, and starts: the cache's client trusts only public certificate
    /// authorities, so a cache under a private name could take TLS only with
    /// a public certificate, and the server sends nothing to `APP_WEB_URL`,
    /// whose web app is the project's. A password over plain SMTP or AMQP is
    /// refused instead, as the configuration is read, and so are
    /// credentials over `http` to the OTLP endpoints and `SENTRY_DSN`.
    pub fn sent_in_clear(&self) -> Vec<SentInClear> {
        let mut found = BTreeMap::new();
        let modules = self
            .modules
            .values()
            .filter_map(|module| module.cache.as_ref())
            .flat_map(|cache| [&cache.writer, &cache.reader]);
        let windows = self
            .cache
            .as_ref()
            .filter(|_| self.keeps_read_your_writes())
            .map(|central| &central.writer);
        // A module reuses the central cache's endpoints, and a cache
        // without a replica reads from its writer: each is named once.
        for endpoint in modules.chain(windows) {
            let in_clear = reqwest::Url::parse(&endpoint.url).is_ok_and(|url| {
                matches!(url.scheme(), "redis" | "valkey") && password_off_machine(&url)
            });
            if in_clear {
                found.insert(
                    endpoint.variable.clone(),
                    "is redis:// or valkey:// with a password, to a server off this machine: \
                     the password, and every entry, cross the network in clear. Use rediss:// \
                     or valkeys://",
                );
            }
        }
        let web_url_in_clear = reqwest::Url::parse(&self.http.web_url)
            .is_ok_and(|url| url.scheme() == "http" && !url.host_str().is_some_and(is_loopback));
        if web_url_in_clear {
            found.insert(
                "APP_WEB_URL".to_owned(),
                "is http, to a web app off this machine: whoever is on the way can change the \
                 page that a verification or password-reset link opens, and read the link's \
                 token there. Use https",
            );
        }
        found
            .into_iter()
            .map(|(variable, why)| SentInClear { variable, why })
            .collect()
    }

    /// Refuses GraphiQL without introspection, and either while `graphql`,
    /// the API that they are part of, is off, with an error that names both
    /// settings: GraphiQL reads the schema by introspection, so its page
    /// would load and then find no schema. Only `serve` calls this, as only
    /// it serves GraphQL: `migrate`, `work` and the commands that repair
    /// access run whatever these settings say.
    pub fn check_graphiql(&self, graphql: bool) -> Result<(), ConfigError> {
        let (graphiql, introspection) = (self.http.graphiql, self.http.graphql_introspection);
        match (graphql, graphiql, introspection) {
            (false, true, _) => Err(ConfigError::WithoutGraphql("APP_GRAPHIQL")),
            (false, false, true) => Err(ConfigError::WithoutGraphql("APP_GRAPHQL_INTROSPECTION")),
            (true, true, false) => Err(ConfigError::GraphiqlWithoutIntrospection),
            (true, true, true) | (_, false, false) | (true, false, true) => Ok(()),
        }
    }
}

/// Reads settings from the process's environment: gives `read` what looks a
/// variable up, as [`Config::from_lookup`] takes it. Where `read` asks for a
/// variable whose value is not UTF-8, that is the error, whatever `read` makes
/// of it. To `read` it looks unset, and for some settings, such as
/// `AUTH_OIDC_REQUIRED_CLAIM`, unset lets everyone in.
pub fn from_process<T>(
    read: impl FnOnce(&dyn Fn(&str) -> Option<String>) -> Result<T, ConfigError>,
) -> Result<T, ConfigError> {
    let unreadable = RefCell::new(None);
    let read = read(&|name| {
        environment::of_process(name).unwrap_or_else(|NotUtf8| {
            unreadable.replace(Some(name.to_owned()));
            None
        })
    });
    match unreadable.into_inner() {
        Some(name) => Err(ConfigError::NotUtf8(name)),
        None => read,
    }
}

struct Env<F>(F);

impl<F: Fn(&str) -> Option<String>> Env<F> {
    fn required(&self, name: &'static str) -> Result<String, ConfigError> {
        (self.0)(name).ok_or(ConfigError::Missing(name))
    }

    /// The value, unless the variable is unset or blank.
    fn optional(&self, name: &str) -> Option<String> {
        (self.0)(name).filter(|value| !value.trim().is_empty())
    }

    /// The value; a variable that is unset or blank is missing.
    fn non_blank(&self, name: &'static str) -> Result<String, ConfigError> {
        self.optional(name).ok_or(ConfigError::Missing(name))
    }

    /// The value, or `default` if the variable is unset or blank.
    fn optional_or(&self, name: &str, default: &str) -> String {
        self.optional(name).unwrap_or_else(|| default.to_owned())
    }

    /// A claim and the value that it must hold, split at the first `=`, each
    /// without the spaces around it: none only if the variable is not there.
    /// A blank one is refused, where for other settings it means unset: it
    /// would let in everyone whom the setting was to keep out.
    fn required_claim(
        &self,
        name: &'static str,
    ) -> Result<Option<RequiredClaimConfig>, ConfigError> {
        let Some(value) = (self.0)(name) else {
            return Ok(None);
        };
        let (claim, wanted) = value.split_once('=').unwrap_or_default();
        let (claim, wanted) = (claim.trim(), wanted.trim());
        if claim.is_empty() || wanted.is_empty() {
            return Err(ConfigError::Invalid {
                name,
                reason: "expected a claim of the provider's tokens and the value that lets \
                         people in, such as `tenant=employees`. To let in everyone with a good \
                         token, take the variable away: here, blank does not mean unset"
                    .to_owned(),
                value,
            });
        }
        Ok(Some(RequiredClaimConfig {
            claim: claim.to_owned(),
            value: wanted.to_owned(),
        }))
    }

    /// The values separated by commas, each without the spaces around it,
    /// leaving out the empty ones: none if the variable is unset or blank.
    fn list(&self, name: &str) -> Vec<String> {
        self.optional(name).map_or_else(Vec::new, |value| {
            value
                .split(',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_owned)
                .collect()
        })
    }

    /// Ids separated by commas, or none if the variable is unset or blank.
    /// The error says which one is no id, and never what it is: it may be an
    /// address, or a token, that somebody put there by mistake.
    fn ids(&self, name: &'static str) -> Result<Option<BTreeSet<Uuid>>, ConfigError> {
        if self.optional(name).is_none() {
            return Ok(None);
        }
        let invalid = |reason: String| ConfigError::InvalidSecret { name, reason };
        let mut ids = BTreeSet::new();
        for (index, id) in self.list(name).iter().enumerate() {
            let id = Uuid::parse_str(id).map_err(|_| {
                invalid(format!(
                    "number {} on the list is no id: list the ids of users and service accounts, \
                     such as 0193b2c4-7a31-7c5e-9d20-3f1a6b8e4c52, separated by commas",
                    index + 1
                ))
            })?;
            ids.insert(id);
        }
        if ids.is_empty() {
            return Err(invalid(
                "it has commas and no id. Leave it blank for no list".to_owned(),
            ));
        }
        Ok(Some(ids))
    }

    /// Origins separated by commas, each written as browsers send it in
    /// `Origin`, which is what they are compared with: lowercase, without
    /// a default port or a trailing slash. Never `*`: each origin is named.
    fn origins(&self, name: &'static str) -> Result<Vec<String>, ConfigError> {
        let Some(value) = self.optional(name) else {
            return Ok(Vec::new());
        };
        let invalid = |reason: String| ConfigError::Invalid {
            name,
            value: value.clone(),
            reason,
        };
        let mut origins = Vec::new();
        for named in value.split(',').map(str::trim).filter(|o| !o.is_empty()) {
            if named == "*" {
                return Err(invalid(
                    "`*` would let every website call the API from its visitors' browsers: \
                     list each origin, such as https://app.example.com"
                        .to_owned(),
                ));
            }
            origins.push(origin(named).map_err(invalid)?);
        }
        Ok(origins)
    }

    /// Hosts separated by commas, or none if the variable is unset or blank.
    /// One that has commas and no host is refused: whoever set it meant a
    /// list, and none would have the server answer for every host.
    fn hosts(&self, name: &'static str) -> Result<Vec<AllowedHost>, ConfigError> {
        let Some(value) = self.optional(name) else {
            return Ok(Vec::new());
        };
        let hosts: Result<Vec<_>, _> = self
            .list(name)
            .iter()
            .map(|entry| AllowedHost::parse(entry))
            .collect();
        let reason = match hosts {
            Ok(hosts) if !hosts.is_empty() => return Ok(hosts),
            Ok(_) => {
                "it has commas and no host. Leave it blank to answer for every host".to_owned()
            }
            Err(reason) => reason,
        };
        Err(ConfigError::Invalid {
            name,
            value,
            reason,
        })
    }

    /// `APP_PUBLIC_URL`, an [`origin`], and `https` but on this machine.
    /// Another scheme is refused, not warned of, as `APP_WEB_URL`'s is: what
    /// goes there is this server's to protect.
    fn public_url(&self) -> Result<Option<String>, ConfigError> {
        let name = "APP_PUBLIC_URL";
        let Some(value) = self.optional(name) else {
            return Ok(None);
        };
        let checked = origin(value.trim()).and_then(|url| {
            let in_clear = reqwest::Url::parse(&url).is_ok_and(|url| {
                url.scheme() == "http" && !url.host_str().is_some_and(is_loopback)
            });
            if in_clear {
                return Err(
                    "it must begin with https://, unless it is on this machine: people type \
                     their passwords on a page there, and apps get tokens from it"
                        .to_owned(),
                );
            }
            Ok(url)
        });
        checked.map(Some).map_err(|reason| ConfigError::Invalid {
            name,
            value,
            reason,
        })
    }

    /// Refuses `AUTH_CONNECTED_APPS` where it could not work: without the
    /// address that apps are told, or while an identity provider keeps the
    /// accounts, which people let apps into on its own pages.
    fn check_connected_apps(&self, config: &Config) -> Result<(), ConfigError> {
        if self.list("AUTH_CONNECTED_APPS").is_empty() {
            return Ok(());
        }
        match &config.auth {
            AuthConfig::Oidc(_) => Err(ConfigError::ConnectedAppsBehindProvider),
            AuthConfig::Builtin(_) if config.http.public_url.is_none() => {
                Err(ConfigError::ConnectedAppsWithoutPublicUrl)
            }
            AuthConfig::Builtin(_) => Ok(()),
        }
    }

    /// What OpenTelemetry exports, if anything: see [`OtelConfig`].
    fn otel(&self) -> Result<Option<OtelConfig>, ConfigError> {
        if self.flag("OTEL_SDK_DISABLED")? {
            return Ok(None);
        }
        let traces = self.signal("OTEL_TRACES_EXPORTER", "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT")?;
        let metrics = self.signal(
            "OTEL_METRICS_EXPORTER",
            "OTEL_EXPORTER_OTLP_METRICS_ENDPOINT",
        )?;
        let logs = self.signal("OTEL_LOGS_EXPORTER", "OTEL_EXPORTER_OTLP_LOGS_ENDPOINT")?;
        if !(traces || metrics || logs) {
            return Ok(None);
        }
        for &(name, check) in OTLP_CHECKS {
            if let Some(value) = self.optional(name) {
                check_otlp(name, check, value)?;
            }
        }
        for (enabled, endpoint, headers) in [
            (
                traces,
                "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
                "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
            ),
            (
                metrics,
                "OTEL_EXPORTER_OTLP_METRICS_ENDPOINT",
                "OTEL_EXPORTER_OTLP_METRICS_HEADERS",
            ),
            (
                logs,
                "OTEL_EXPORTER_OTLP_LOGS_ENDPOINT",
                "OTEL_EXPORTER_OTLP_LOGS_HEADERS",
            ),
        ] {
            if enabled {
                self.check_otlp_transport(endpoint, headers)?;
            }
        }
        if traces {
            self.check_sampler()?;
        }
        Ok(Some(OtelConfig {
            service_name: self.optional("OTEL_SERVICE_NAME"),
            traces,
            metrics,
            logs,
            propagators: self.propagators()?,
        }))
    }

    /// Refuses to send credentials in clear: a signal whose requests carry
    /// headers, or a user name in the URL, to an `http://` endpoint off
    /// this machine. The endpoint and headers are found as the SDK finds
    /// them: the signal's own variable, else the shared one (any value of
    /// the signal's headers, even empty, replaces the shared ones). A
    /// collector on this machine, or one that takes no key, may use http.
    fn check_otlp_transport(
        &self,
        endpoint: &'static str,
        headers: &'static str,
    ) -> Result<(), ConfigError> {
        let (name, url) = match (self.0)(endpoint).filter(|url| !url.is_empty()) {
            Some(url) => (endpoint, url),
            None => match (self.0)("OTEL_EXPORTER_OTLP_ENDPOINT").filter(|url| !url.is_empty()) {
                Some(url) => ("OTEL_EXPORTER_OTLP_ENDPOINT", url),
                // The SDK's default, on this machine.
                None => return Ok(()),
            },
        };
        let headers = (self.0)(headers).or_else(|| (self.0)("OTEL_EXPORTER_OTLP_HEADERS"));
        let has_headers = headers.is_some_and(|headers| !headers.trim().is_empty());
        let Ok(url) = reqwest::Url::parse(url.trim()) else {
            return Err(ConfigError::InvalidSecret {
                name,
                reason: "it is not a URL, such as https://otlp.example.com".to_owned(),
            });
        };
        let has_user = !url.username().is_empty() || url.password().is_some();
        let off_machine = !url.host_str().is_some_and(is_loopback);
        if url.scheme() == "http" && off_machine && (has_headers || has_user) {
            return Err(ConfigError::InvalidSecret {
                name,
                reason: "it is http, off this machine, and its requests carry credentials, \
                         which would cross the network in clear: use https"
                    .to_owned(),
            });
        }
        Ok(())
    }

    /// Whether a signal is exported: as its `OTEL_<SIGNAL>_EXPORTER` says,
    /// `otlp` or `none`, and when that is unset, once it has an endpoint.
    fn signal(&self, exporter: &'static str, endpoint: &str) -> Result<bool, ConfigError> {
        let Some(value) = self.optional(exporter) else {
            return Ok(self.optional(endpoint).is_some()
                || self.optional("OTEL_EXPORTER_OTLP_ENDPOINT").is_some());
        };
        match value.trim().to_ascii_lowercase().as_str() {
            "otlp" => Ok(true),
            "none" => Ok(false),
            _ => Err(ConfigError::Invalid {
                name: exporter,
                value,
                reason: "expected `otlp` or `none`".to_owned(),
            }),
        }
    }

    /// `OTEL_TRACES_SAMPLER` and `OTEL_TRACES_SAMPLER_ARG`, which the SDK
    /// reads exactly as written. It would keep every trace instead of a
    /// sampler it does not know, or a ratio it cannot read.
    fn check_sampler(&self) -> Result<(), ConfigError> {
        let name = "OTEL_TRACES_SAMPLER";
        let Some(sampler) = self.optional(name) else {
            return Ok(());
        };
        match sampler.as_str() {
            "always_on" | "always_off" | "parentbased_always_on" | "parentbased_always_off" => {
                Ok(())
            }
            "traceidratio" | "parentbased_traceidratio" => {
                let name = "OTEL_TRACES_SAMPLER_ARG";
                let value = (self.0)(name).unwrap_or_default();
                match value.parse::<f64>() {
                    Ok(ratio) if (0.0..=1.0).contains(&ratio) => Ok(()),
                    _ => Err(ConfigError::Invalid {
                        name,
                        value,
                        reason: format!(
                            "`{sampler}` needs the share of traces to keep, from `0` to `1`, \
                             such as `0.1`"
                        ),
                    }),
                }
            }
            _ => Err(ConfigError::Invalid {
                name,
                value: sampler,
                reason: "expected `parentbased_traceidratio` (with OTEL_TRACES_SAMPLER_ARG), \
                         `traceidratio`, `parentbased_always_on`, `parentbased_always_off`, \
                         `always_on` or `always_off`"
                    .to_owned(),
            }),
        }
    }

    /// `OTEL_PROPAGATORS`: a comma-separated list.
    fn propagators(&self) -> Result<Propagators, ConfigError> {
        let name = "OTEL_PROPAGATORS";
        let Some(value) = self.optional(name) else {
            return Ok(Propagators {
                trace_context: true,
                baggage: true,
            });
        };
        let mut propagators = Propagators {
            trace_context: false,
            baggage: false,
        };
        for propagator in value.split(',').map(str::trim) {
            match propagator.to_ascii_lowercase().as_str() {
                "tracecontext" => propagators.trace_context = true,
                "baggage" => propagators.baggage = true,
                "none" | "" => {}
                _ => {
                    return Err(ConfigError::Invalid {
                        name,
                        value: value.clone(),
                        reason: format!(
                            "{propagator:?} is not built in: use `tracecontext`, `baggage` or \
                             `none`; a collector can translate others"
                        ),
                    });
                }
            }
        }
        Ok(propagators)
    }

    /// A boolean as OpenTelemetry writes them: `true` or `false`, in any
    /// case. Unset or blank is false.
    fn flag(&self, name: &'static str) -> Result<bool, ConfigError> {
        match self.optional(name) {
            None => Ok(false),
            Some(value) if value.trim().eq_ignore_ascii_case("true") => Ok(true),
            Some(value) if value.trim().eq_ignore_ascii_case("false") => Ok(false),
            Some(value) => Err(ConfigError::Invalid {
                name,
                value,
                reason: "expected `true` or `false`".to_owned(),
            }),
        }
    }

    /// How many of something the process carries at once: 1 or more. It is
    /// held to that with a `tokio::sync::Semaphore`, which panics above its
    /// `MAX_PERMITS` (`usize::MAX >> 3`), so such a value is refused with a
    /// clear error instead.
    fn at_once(
        &self,
        name: &'static str,
        default: &'static str,
    ) -> Result<NonZeroUsize, ConfigError> {
        let value: NonZeroUsize = self.parse_or(name, default)?;
        if value.get() > usize::MAX >> 3 {
            return Err(ConfigError::Invalid {
                name,
                value: value.to_string(),
                reason: format!("must be at most {}", usize::MAX >> 3),
            });
        }
        Ok(value)
    }

    /// `FILES_MAX_BYTES`, 10 MiB by default, and at most
    /// [`MAX_FILES_MAX_BYTES`].
    fn files_max_bytes(&self) -> Result<usize, ConfigError> {
        let max_bytes: usize = self.parse_or("FILES_MAX_BYTES", "10485760")?;
        if max_bytes > MAX_FILES_MAX_BYTES {
            return Err(ConfigError::Invalid {
                name: "FILES_MAX_BYTES",
                value: max_bytes.to_string(),
                reason: format!(
                    "at most {MAX_FILES_MAX_BYTES} bytes (2 GiB less one byte): GraphQL sends a \
                     file's size as an Int, which holds 32 bits"
                ),
            });
        }
        Ok(max_bytes)
    }

    /// `JOBS_SQS_QUEUE_URL`, the URL of a standard queue: a FIFO queue
    /// cannot delay one message.
    fn sqs_queue_url(&self) -> Result<String, ConfigError> {
        let url = self.non_blank("JOBS_SQS_QUEUE_URL")?;
        if url.trim_end_matches('/').ends_with(".fifo") {
            return Err(ConfigError::Invalid {
                name: "JOBS_SQS_QUEUE_URL",
                value: url,
                reason: "a FIFO queue cannot delay one message: use a standard queue".to_owned(),
            });
        }
        Ok(url)
    }

    /// `JOBS_RABBITMQ_URL`, the broker's `amqp://` or `amqps://` URL. It
    /// usually holds a password, so no error repeats it. Its password goes
    /// to a broker off this machine only over TLS, `amqps://`: lapin signs
    /// in with PLAIN, which sends it as written.
    fn rabbitmq_url(&self) -> Result<Endpoint, ConfigError> {
        let name = "JOBS_RABBITMQ_URL";
        let url = self.non_blank(name)?;
        if !(url.starts_with("amqp://") || url.starts_with("amqps://")) {
            return Err(ConfigError::InvalidSecret {
                name,
                reason: "expected an `amqp://` or `amqps://` URL".to_owned(),
            });
        }
        refuse_password_in_clear(
            name,
            &url,
            |url| url.scheme() == "amqp",
            "it would send its password in clear to a broker off this machine: use amqps://",
        )?;
        Ok(Endpoint::new(name, url))
    }

    /// `MAIL_SMTP_URL`, Mailpit's `smtp://localhost:1025` by default. Its
    /// password goes to a server off this machine only over TLS: `smtps://`,
    /// or `smtp://` with `?tls=required`, which stops unless the server
    /// takes STARTTLS. Plain `smtp://` would send it, and every email, in
    /// clear, and so would `?tls=opportunistic` whenever STARTTLS is not
    /// offered, which whoever is on the way can arrange.
    fn smtp_url(&self) -> Result<String, ConfigError> {
        let name = "MAIL_SMTP_URL";
        let url: String = self.parse_or(name, "smtp://localhost:1025")?;
        refuse_password_in_clear(
            name,
            &url,
            |url| {
                url.scheme() == "smtp"
                    && !url
                        .query_pairs()
                        .any(|(key, value)| key == "tls" && value == "required")
            },
            "it would send its password, and every email, in clear to a server off this \
             machine: use smtps://, or smtp:// with ?tls=required, never \
             ?tls=opportunistic, which goes on in clear when STARTTLS is not offered",
        )?;
        Ok(url)
    }

    /// Email through `provider`'s HTTP API, with `MAIL_API_KEY`.
    fn mail_api(&self, provider: MailProvider) -> Result<MailTransport, ConfigError> {
        Ok(MailTransport::Api(MailApiConfig {
            provider,
            api_key: self.non_blank("MAIL_API_KEY")?,
            api_url: self.optional("MAIL_API_URL"),
        }))
    }

    fn endpoint(&self, name: &str) -> Option<Endpoint> {
        self.optional(name).map(|url| Endpoint::new(name, url))
    }

    /// The database that `<name>_URL` names, if it is set, with a pool of
    /// `<name>_MAX_CONNECTIONS`, or else as large as that of `other`, which
    /// keeps `<name>_MIN_CONNECTIONS` open, or else what `other` keeps.
    fn database(
        &self,
        name: &str,
        other: &DatabaseEndpoint,
    ) -> Result<Option<DatabaseEndpoint>, ConfigError> {
        let sized_by = format!("{name}_MAX_CONNECTIONS");
        let max_connections = self.pool_size(&sized_by)?;
        let minimum = self.pool_minimum(&format!("{name}_MIN_CONNECTIONS"))?;
        let Some(endpoint) = self.endpoint(&format!("{name}_URL")) else {
            return match (max_connections, minimum) {
                (Some(_), _) => Err(ConfigError::PoolWithoutDatabase(name.to_owned())),
                (None, Some(_)) => Err(ConfigError::MinimumWithoutDatabase(name.to_owned())),
                (None, None) => Ok(None),
            };
        };
        let (max_connections, sized_by) = match max_connections {
            Some(size) => (size, sized_by),
            None => (other.max_connections, other.sized_by.clone()),
        };
        Ok(Some(DatabaseEndpoint {
            endpoint,
            max_connections,
            sized_by,
            minimum: minimum.or_else(|| other.minimum.clone()),
        }))
    }

    /// The connections that a pool keeps open, unless the variable is unset
    /// or blank: a number, 0 or more.
    fn pool_minimum(&self, name: &str) -> Result<Option<PoolMinimum>, ConfigError> {
        let Some(value) = self.optional(name) else {
            return Ok(None);
        };
        match value.parse() {
            Ok(connections) => Ok(Some(PoolMinimum {
                connections,
                set_by: name.to_owned(),
            })),
            Err(err) => Err(ConfigError::InvalidPoolSize {
                name: name.to_owned(),
                value,
                reason: format!("{err}"),
            }),
        }
    }

    /// The size of a pool, unless the variable is unset or blank.
    fn pool_size(&self, name: &str) -> Result<Option<NonZeroU32>, ConfigError> {
        let Some(value) = self.optional(name) else {
            return Ok(None);
        };
        match value.parse() {
            Ok(size) => Ok(Some(size)),
            Err(err) => Err(ConfigError::InvalidPoolSize {
                name: name.to_owned(),
                value,
                reason: err.to_string(),
            }),
        }
    }

    /// `module`'s database and cache: its own, or else the central ones.
    fn module(
        &self,
        module: &str,
        database: &Endpoints<DatabaseEndpoint>,
        cache: Option<&Endpoints>,
    ) -> Result<ModuleConfig, ConfigError> {
        let prefix = module.to_ascii_uppercase();
        let writer = self.database(&format!("{prefix}_DATABASE"), &database.writer)?;
        let its_writer = writer.as_ref().unwrap_or(&database.writer);
        let reader = self.database(&format!("{prefix}_DATABASE_READ"), its_writer)?;
        // With the central database to fall back on, there always is one.
        let database = Endpoints::resolve(writer, reader, Some(database))
            .ok()
            .flatten()
            .unwrap_or_else(|| database.clone());
        let own = |name: &str| self.endpoint(&format!("{prefix}_{name}"));
        let cache = Endpoints::resolve(own("CACHE_URL"), own("CACHE_READ_URL"), cache).map_err(
            |reader| ConfigError::ReaderWithoutWriter {
                reader: reader.variable,
                writer: format!("{prefix}_CACHE_URL or CACHE_URL"),
            },
        )?;
        Ok(ModuleConfig { database, cache })
    }

    /// The value, parsed, unless the variable is unset or blank.
    fn parse_optional<T>(&self, name: &'static str) -> Result<Option<T>, ConfigError>
    where
        T: FromStr,
        T::Err: fmt::Display,
    {
        self.optional(name)
            .map(|value| {
                value.parse().map_err(|err: T::Err| ConfigError::Invalid {
                    name,
                    reason: err.to_string(),
                    value,
                })
            })
            .transpose()
    }

    /// A time limit in whole seconds, or `default`; `0` turns it off.
    fn seconds_or_off(
        &self,
        name: &'static str,
        default: &str,
    ) -> Result<Option<Duration>, ConfigError> {
        let seconds = self.parse_or(name, default)?;
        Ok((seconds > 0).then(|| Duration::from_secs(seconds)))
    }

    /// A retention period: a whole number of days, from 1 to
    /// [`MAX_RETENTION_DAYS`], or `default`.
    fn days(&self, name: &'static str, default: &str) -> Result<Duration, ConfigError> {
        let days: u32 = self.parse_or(name, default)?;
        if !(1..=MAX_RETENTION_DAYS).contains(&days) {
            return Err(ConfigError::Invalid {
                name,
                value: days.to_string(),
                reason: format!("expected a number of days from 1 to {MAX_RETENTION_DAYS}"),
            });
        }
        Ok(Duration::from_secs(u64::from(days) * 24 * 60 * 60))
    }

    /// `APP_RATE_LIMIT_*`: see [`RequestLimitsConfig`].
    fn request_limits(&self) -> Result<RequestLimitsConfig, ConfigError> {
        let default = RequestLimitsConfig::default();
        let count = |name, default: u32| self.parse_or(name, &default.to_string());
        Ok(RequestLimitsConfig {
            window: Duration::from_secs(self.parse_or(
                "APP_RATE_LIMIT_WINDOW_SECS",
                &default.window.as_secs().to_string(),
            )?),
            per_principal: count("APP_RATE_LIMIT_PER_PRINCIPAL", default.per_principal)?,
            per_address: count("APP_RATE_LIMIT_PER_ADDRESS", default.per_address)?,
        })
    }

    /// `AUTH_LIMIT_*`: see [`AttemptLimitsConfig`].
    fn attempt_limits(&self) -> Result<AttemptLimitsConfig, ConfigError> {
        let default = AttemptLimitsConfig::default();
        let count = |name, default: u32| self.parse_or(name, &default.to_string());
        Ok(AttemptLimitsConfig {
            window: Duration::from_secs(self.parse_or(
                "AUTH_LIMIT_WINDOW_SECS",
                &default.window.as_secs().to_string(),
            )?),
            sign_in_per_address: count(
                "AUTH_LIMIT_SIGN_IN_PER_ADDRESS",
                default.sign_in_per_address,
            )?,
            sign_in_per_email: count("AUTH_LIMIT_SIGN_IN_PER_EMAIL", default.sign_in_per_email)?,
            sign_up_per_address: count(
                "AUTH_LIMIT_SIGN_UP_PER_ADDRESS",
                default.sign_up_per_address,
            )?,
            password_reset_per_address: count(
                "AUTH_LIMIT_PASSWORD_RESET_PER_ADDRESS",
                default.password_reset_per_address,
            )?,
            password_reset_per_email: count(
                "AUTH_LIMIT_PASSWORD_RESET_PER_EMAIL",
                default.password_reset_per_email,
            )?,
            password_change_per_address: count(
                "AUTH_LIMIT_PASSWORD_CHANGE_PER_ADDRESS",
                default.password_change_per_address,
            )?,
            password_change_per_user: count(
                "AUTH_LIMIT_PASSWORD_CHANGE_PER_USER",
                default.password_change_per_user,
            )?,
            verification_per_address: count(
                "AUTH_LIMIT_VERIFICATION_PER_ADDRESS",
                default.verification_per_address,
            )?,
            verification_per_user: count(
                "AUTH_LIMIT_VERIFICATION_PER_USER",
                default.verification_per_user,
            )?,
            token_per_address: count("AUTH_LIMIT_TOKEN_PER_ADDRESS", default.token_per_address)?,
            connect_app_per_address: count(
                "AUTH_LIMIT_CONNECT_APP_PER_ADDRESS",
                default.connect_app_per_address,
            )?,
        })
    }

    fn parse_or<T>(&self, name: &'static str, default: &str) -> Result<T, ConfigError>
    where
        T: FromStr,
        T::Err: fmt::Display,
    {
        let value = (self.0)(name).unwrap_or_else(|| default.to_owned());
        value.parse().map_err(|err: T::Err| ConfigError::Invalid {
            name,
            reason: err.to_string(),
            value,
        })
    }
}

/// Checks one of [`OTLP_CHECKS`].
/// Values are checked as the SDK reads them, which is without trimming:
/// it would not apply `" 5000 "` or `" gzip "`.
fn check_otlp(name: &'static str, check: OtlpCheck, value: String) -> Result<(), ConfigError> {
    let normalized = value.to_ascii_lowercase();
    let reason = match check {
        OtlpCheck::Headers => {
            return check_headers(&value)
                .map_err(|reason| ConfigError::InvalidSecret { name, reason });
        }
        OtlpCheck::Protocol if normalized == "http/protobuf" => return Ok(()),
        OtlpCheck::Protocol => {
            "only `http/protobuf` is built in: use the OTLP/HTTP endpoint, port 4318 on a collector"
        }
        OtlpCheck::Compression if matches!(normalized.as_str(), "gzip" | "none") => return Ok(()),
        OtlpCheck::Compression => "expected `gzip` or `none`",
        OtlpCheck::Timeout if normalized.parse::<u64>().is_ok() => return Ok(()),
        OtlpCheck::Timeout => "expected a number of milliseconds, such as `10000`",
        OtlpCheck::Temporality
            if matches!(normalized.as_str(), "cumulative" | "delta" | "lowmemory") =>
        {
            return Ok(());
        }
        OtlpCheck::Temporality => "expected `cumulative`, `delta` or `lowmemory`",
    };
    Err(ConfigError::Invalid {
        name,
        value,
        reason: reason.to_owned(),
    })
}

/// Checks headers written as OpenTelemetry's variables take them:
/// `name=value` pairs, separated by commas, with values percent-encoded,
/// such as `Authorization=Basic%20dXNlcjpwYXNz`.
fn check_headers(value: &str) -> Result<(), String> {
    for (index, pair) in value.split(',').map(str::trim).enumerate() {
        let place = index + 1;
        if pair.is_empty() {
            continue;
        }
        let Some((name, value)) = pair.split_once('=') else {
            return Err(format!(
                "header {place} has no `=`: write each as `name=value`, separated by commas"
            ));
        };
        let name = name.trim();
        if name.is_empty() || !name.bytes().all(is_token_byte) {
            return Err(format!("header {place} has no valid name before its `=`"));
        }
        let decoded = percent_decode(value.trim()).ok_or_else(|| {
            format!("header {place}'s value has a `%` not followed by two hex digits")
        })?;
        // The SDK drops these without a word, and the backend answers 401.
        if decoded.is_empty() {
            return Err(format!("header {place} has no value after its `=`"));
        }
        if decoded
            .iter()
            .any(|&byte| byte != b'\t' && !(b' '..=b'~').contains(&byte))
        {
            return Err(format!(
                "header {place}'s value has a character that headers cannot carry, such as a \
                 line break or a letter outside ASCII"
            ));
        }
    }
    Ok(())
}

/// A character allowed in a header's name (RFC 9110's `tchar`).
fn is_token_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&byte)
}

/// `%XX` sequences turned into their bytes; `None` for a broken one.
fn percent_decode(value: &str) -> Option<Vec<u8>> {
    let mut rest = value.as_bytes();
    let mut decoded = Vec::with_capacity(rest.len());
    while let [byte, after @ ..] = rest {
        rest = after;
        if *byte == b'%' {
            let (hex, after) = rest.split_at_checked(2)?;
            decoded.push(u8::from_str_radix(std::str::from_utf8(hex).ok()?, 16).ok()?);
            rest = after;
        } else {
            decoded.push(*byte);
        }
    }
    Some(decoded)
}

/// `origin`, if it is one as browsers send it in `Origin`: `http` or
/// `https` and a host, in lowercase, with a port if it is not the scheme's,
/// and nothing after them, not even a slash. If not, says what is wrong.
fn origin(origin: &str) -> Result<String, String> {
    let url = reqwest::Url::parse(origin).ok().filter(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
    });
    match url.map(|url| url.origin().ascii_serialization()) {
        Some(serialized) if serialized == origin => Ok(serialized),
        Some(serialized) => Err(format!(
            "{origin:?} is not written as browsers send it: write {serialized:?}"
        )),
        None => Err(format!(
            "{origin:?} is not an origin: a scheme, http or https, and a host, with a port if it \
             is not the scheme's, and nothing after them, such as https://app.example.com"
        )),
    }
}

/// Whether `host`, as a URL writes it, names this machine.
pub(crate) fn is_loopback(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
}

/// Whether `url` holds a password, which `Url` reads only when it is not
/// empty, for a host off this machine.
fn password_off_machine(url: &reqwest::Url) -> bool {
    url.password().is_some() && !url.host_str().is_some_and(is_loopback)
}

/// Refuses `url`, the value of `name`, when it would send its password in
/// clear: when it holds one, for a host off this machine, and `in_clear`
/// says that its scheme and parameters ask for no TLS. It is read as its
/// client reads it, with `Url`, which writes the scheme in lower case. A URL
/// that `Url` cannot read is left to its client, which refuses it, or, as
/// lapin does with an `amqp://` URL that names no host, reads it as on this
/// machine. `reason` says what to use instead: no error repeats the URL.
fn refuse_password_in_clear(
    name: &'static str,
    url: &str,
    in_clear: impl Fn(&reqwest::Url) -> bool,
    reason: &str,
) -> Result<(), ConfigError> {
    match reqwest::Url::parse(url) {
        Ok(url) if password_off_machine(&url) && in_clear(&url) => {
            Err(ConfigError::InvalidSecret {
                name,
                reason: reason.to_owned(),
            })
        }
        _ => Ok(()),
    }
}

/// `SENTRY_DSN`, if Sentry can use it. The reason given never repeats it.
/// It must be https, unless Sentry runs on this machine: the DSN's key
/// goes with every event.
fn sentry_dsn(dsn: String) -> Result<String, ConfigError> {
    match dsn.trim().parse::<sentry::types::Dsn>() {
        Ok(parsed)
            if parsed.scheme() == sentry::types::Scheme::Http && !is_loopback(parsed.host()) =>
        {
            Err(ConfigError::InvalidSecret {
                name: "SENTRY_DSN",
                reason: "it is http, so its key and every event would cross the network in \
                         clear: use the https DSN that Sentry gives"
                    .to_owned(),
            })
        }
        Ok(_) => Ok(dsn.trim().to_owned()),
        Err(err) => Err(ConfigError::InvalidSecret {
            name: "SENTRY_DSN",
            reason: format!("{err}; it looks like https://<public key>@<host>/<project id>"),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn config(vars: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        Config::from_lookup("my-api", &["orders", "files"], |name| {
            vars.get(name).cloned()
        })
    }

    fn files(vars: &[(&str, &str)]) -> Result<FilesConfig, ConfigError> {
        FilesConfig::from_lookup(|name| {
            let set = vars.iter().find(|(variable, _)| *variable == name);
            set.map(|(_, value)| (*value).to_owned())
        })
    }

    const SECRET: (&str, &str) = ("AUTH_JWT_SECRET", "a-secret-of-at-least-thirty-two-bytes");
    const DATABASE: (&str, &str) = ("DATABASE_URL", "postgres://central/app");

    fn endpoint(variable: &str, url: &str) -> Endpoint {
        Endpoint::new(variable, url.to_owned())
    }

    /// A database whose pool has the default size, and keeps it all open.
    fn database(variable: &str, url: &str) -> DatabaseEndpoint {
        DatabaseEndpoint {
            endpoint: endpoint(variable, url),
            max_connections: NonZeroU32::new(10).unwrap(),
            sized_by: "DATABASE_MAX_CONNECTIONS".to_owned(),
            minimum: None,
        }
    }

    fn endpoints<E>(writer: E, reader: E) -> Endpoints<E> {
        Endpoints { writer, reader }
    }

    fn module<'a>(config: &'a Config, name: &str) -> &'a ModuleConfig {
        &config.modules[name]
    }

    #[test]
    fn attempts_are_counted_while_any_limit_is_on() {
        let off = AttemptLimitsConfig {
            sign_in_per_address: 0,
            sign_in_per_email: 0,
            sign_up_per_address: 0,
            password_reset_per_address: 0,
            password_reset_per_email: 0,
            password_change_per_address: 0,
            password_change_per_user: 0,
            verification_per_address: 0,
            verification_per_user: 0,
            token_per_address: 0,
            connect_app_per_address: 0,
            ..AttemptLimitsConfig::default()
        };
        let one_on: [fn(&mut AttemptLimitsConfig); 11] = [
            |limits| limits.sign_in_per_address = 1,
            |limits| limits.sign_in_per_email = 1,
            |limits| limits.sign_up_per_address = 1,
            |limits| limits.password_reset_per_address = 1,
            |limits| limits.password_reset_per_email = 1,
            |limits| limits.password_change_per_address = 1,
            |limits| limits.password_change_per_user = 1,
            |limits| limits.verification_per_address = 1,
            |limits| limits.verification_per_user = 1,
            |limits| limits.token_per_address = 1,
            |limits| limits.connect_app_per_address = 1,
        ];

        let counts = |limits: AttemptLimitsConfig, apps: &[&str]| {
            let AuthConfig::Builtin(mut auth) = config(&[DATABASE, SECRET]).unwrap().auth else {
                panic!("the server keeps the accounts by default");
            };
            auth.limits = limits;
            auth.connected_apps = apps.iter().map(ToString::to_string).collect();
            auth.counts_attempts()
        };

        assert!(counts(AttemptLimitsConfig::default(), &[]));
        assert!(!counts(off, &["claude.ai"]));
        for (on, set) in one_on.iter().enumerate() {
            let mut limits = off;
            set(&mut limits);
            assert!(counts(limits, &["claude.ai"]), "limit {on}");
        }
        // The only limit on, by default, in a server that turned every other
        // off before this one existed: no app may ask, so nothing counts.
        let apps_alone = AttemptLimitsConfig {
            connect_app_per_address: 50,
            ..off
        };
        assert!(!counts(apps_alone, &[]));
    }

    #[test]
    fn attempt_limits_are_read_and_zero_turns_one_off() {
        let config = config(&[
            DATABASE,
            SECRET,
            ("AUTH_LIMIT_WINDOW_SECS", "60"),
            ("AUTH_LIMIT_SIGN_IN_PER_ADDRESS", "0"),
            ("AUTH_LIMIT_SIGN_IN_PER_EMAIL", "5"),
            ("AUTH_LIMIT_SIGN_UP_PER_ADDRESS", "6"),
            ("AUTH_LIMIT_PASSWORD_RESET_PER_ADDRESS", "7"),
            ("AUTH_LIMIT_PASSWORD_RESET_PER_EMAIL", "1"),
            ("AUTH_LIMIT_PASSWORD_CHANGE_PER_ADDRESS", "9"),
            ("AUTH_LIMIT_PASSWORD_CHANGE_PER_USER", "4"),
            ("AUTH_LIMIT_VERIFICATION_PER_ADDRESS", "8"),
            ("AUTH_LIMIT_VERIFICATION_PER_USER", "2"),
            ("AUTH_LIMIT_TOKEN_PER_ADDRESS", "1000"),
            ("AUTH_LIMIT_CONNECT_APP_PER_ADDRESS", "9"),
        ])
        .unwrap();

        let AuthConfig::Builtin(auth) = config.auth else {
            panic!("this server keeps the accounts");
        };
        assert_eq!(
            auth.limits,
            AttemptLimitsConfig {
                window: Duration::from_secs(60),
                sign_in_per_address: 0,
                sign_in_per_email: 5,
                sign_up_per_address: 6,
                password_reset_per_address: 7,
                password_reset_per_email: 1,
                password_change_per_address: 9,
                password_change_per_user: 4,
                verification_per_address: 8,
                verification_per_user: 2,
                token_per_address: 1000,
                connect_app_per_address: 9,
            }
        );
        assert!(matches!(
            config_err(&[DATABASE, SECRET, ("AUTH_LIMIT_SIGN_IN_PER_EMAIL", "-1")]),
            ConfigError::Invalid {
                name: "AUTH_LIMIT_SIGN_IN_PER_EMAIL",
                ..
            }
        ));
    }

    #[test]
    fn request_limits_are_read_and_zero_turns_one_off() {
        let config = config(&[
            DATABASE,
            SECRET,
            ("APP_RATE_LIMIT_WINDOW_SECS", "30"),
            ("APP_RATE_LIMIT_PER_PRINCIPAL", "600"),
            ("APP_RATE_LIMIT_PER_ADDRESS", "0"),
        ])
        .unwrap();

        assert_eq!(
            config.http.request_limits,
            RequestLimitsConfig {
                window: Duration::from_secs(30),
                per_principal: 600,
                per_address: 0,
            }
        );
        assert!(matches!(
            config_err(&[DATABASE, SECRET, ("APP_RATE_LIMIT_PER_ADDRESS", "-1")]),
            ConfigError::Invalid {
                name: "APP_RATE_LIMIT_PER_ADDRESS",
                ..
            }
        ));
    }

    #[test]
    fn previous_jwt_secrets_are_a_list_and_the_attempts_key_is_kept_as_set() {
        let previous =
            " secret-secret-secret-secret-secret-1 ,,secret-secret-secret-secret-secret-2,";
        let attempts_key = " bento-bento-bento-bento-bento-bento ";

        let config = config(&[
            DATABASE,
            SECRET,
            ("AUTH_JWT_PREVIOUS_SECRETS", previous),
            ("AUTH_ATTEMPTS_KEY", attempts_key),
        ])
        .unwrap();

        let AuthConfig::Builtin(auth) = config.auth else {
            panic!("this server keeps the accounts");
        };
        assert_eq!(
            auth.jwt_previous_secrets,
            [
                "secret-secret-secret-secret-secret-1",
                "secret-secret-secret-secret-secret-2"
            ],
            "separated by commas, without the spaces around each or the empty ones"
        );
        assert_eq!(
            auth.attempts_key.as_deref(),
            Some(attempts_key),
            "as it is set, as AUTH_JWT_SECRET is"
        );
        let blank = self::config(&[
            DATABASE,
            SECRET,
            ("AUTH_JWT_PREVIOUS_SECRETS", " , "),
            ("AUTH_ATTEMPTS_KEY", " "),
        ])
        .unwrap();
        let AuthConfig::Builtin(auth) = blank.auth else {
            panic!("this server keeps the accounts");
        };
        assert!(auth.jwt_previous_secrets.is_empty());
        assert_eq!(auth.attempts_key, None);
    }

    #[test]
    fn the_modules_encrypt_as_app_encryption_says_with_the_keys_it_is_given() {
        for (value, mode) in [
            ("on", EncryptionMode::On),
            ("both", EncryptionMode::Both),
            ("off", EncryptionMode::Off),
        ] {
            let config = config(&[
                DATABASE,
                ("APP_ENCRYPTION", value),
                ("APP_ENCRYPTION_KEY", "secret"),
                ("APP_ENCRYPTION_PREVIOUS_KEYS", "token, password,"),
            ]);

            let encryption = config.unwrap().encryption;
            assert_eq!(encryption.mode, mode);
            assert_eq!(encryption.key.as_deref(), Some("secret"));
            assert_eq!(encryption.previous_keys, ["token", "password"]);
        }
    }

    fn config_err(vars: &[(&str, &str)]) -> ConfigError {
        config(vars).expect_err("the configuration is refused")
    }

    #[test]
    fn access_admins_lists_ids_and_blank_is_no_list() {
        const ADA: &str = "0193b2c4-7a31-7c5e-9d20-3f1a6b8e4c52";
        const ROBOT: &str = "0193B2C4-7A31-7C5E-9D20-3F1A6B8E4C53";
        let admins = |value| {
            config(&[DATABASE, ("ACCESS_ADMINS", value)])
                .unwrap()
                .admins
        };
        let ids = |ids: &[&str]| {
            let ids = ids.iter().map(|id| Uuid::parse_str(id).unwrap());
            Some(ids.collect::<BTreeSet<_>>())
        };

        assert_eq!(config(&[DATABASE]).unwrap().admins, None);
        assert_eq!(admins(" "), None);
        assert_eq!(admins(ADA), ids(&[ADA]));
        assert_eq!(
            admins(&format!(" {ADA} ,{ROBOT},{ADA},")),
            ids(&[ADA, ROBOT])
        );
    }

    #[test]
    fn what_is_no_list_of_ids_stops_the_start_and_is_not_repeated() {
        const ADA: &str = "0193b2c4-7a31-7c5e-9d20-3f1a6b8e4c52";
        for (value, says) in [
            ("ada@example.com", "number 1 on the list is no id"),
            (&format!("{ADA},admin"), "number 2 on the list is no id"),
            (&format!("{ADA}{ADA}"), "number 1 on the list is no id"),
            (&format!("{ADA} {ADA}"), "number 1 on the list is no id"),
            (",", "no id"),
        ] {
            let refused = config_err(&[DATABASE, ("ACCESS_ADMINS", value)]).to_string();
            assert!(
                refused.starts_with("invalid value for ACCESS_ADMINS") && refused.contains(says),
                "{refused}"
            );
            for typed in ["ada@example.com", "admin,", "admin\""] {
                assert!(!refused.contains(typed), "{refused}");
            }
        }
    }

    #[test]
    fn the_defaults_given_a_database_url_and_a_jwt_secret() {
        let config = config(&[("DATABASE_URL", "postgres://localhost/app"), SECRET]).unwrap();

        assert_eq!(config.http.addr().to_string(), "127.0.0.1:8080");
        assert_eq!(config.http.request_timeout, Duration::from_secs(30));
        assert_eq!(
            config.http.header_read_timeout,
            Some(Duration::from_secs(30))
        );
        assert_eq!(config.http.write_timeout, Some(Duration::from_secs(60)));
        assert_eq!(config.http.max_connections.get(), 1024);
        assert_eq!(config.http.web_url, "http://localhost:3000");
        assert_eq!(config.http.client_ip_header, None);
        assert!(config.http.cors_allowed_origins.is_empty(), "CORS is off");
        assert!(config.http.allowed_hosts.is_empty(), "any host is answered");
        assert!(!config.http.graphiql, "GraphiQL is off");
        assert!(!config.http.graphql_introspection, "introspection is off");
        assert!(!config.http.openapi, "the OpenAPI document is off");
        assert_eq!(
            config.http.request_limits,
            RequestLimitsConfig {
                window: Duration::from_secs(60),
                per_principal: 0,
                per_address: 0,
            },
            "requests are not limited"
        );
        assert!(config.database.run_migrations);
        assert_eq!(config.database.read_your_writes, Duration::from_secs(5));
        assert_eq!(config.cache, None);
        assert_eq!(config.log.format, LogFormat::Pretty);
        assert_eq!(config.encryption.mode, EncryptionMode::On);
        assert_eq!(config.encryption.key, None, "not every command needs it");
        assert!(config.encryption.previous_keys.is_empty());
        let AuthConfig::Builtin(auth) = &config.auth else {
            panic!("this server keeps the accounts by default");
        };
        assert_eq!(auth.jwt_issuer, "my-api", "the program's name");
        assert!(auth.jwt_previous_secrets.is_empty(), "no previous secret");
        assert_eq!(auth.attempts_key, None, "counted by the JWT secret");
        assert!(auth.connected_apps.is_empty(), "no app may ask people");
        assert_eq!(auth.access_token_ttl, Duration::from_secs(15 * 60));
        assert_eq!(auth.refresh_token_ttl, Duration::from_secs(30 * 24 * 3600));
        assert_eq!(auth.token_retention, Duration::from_secs(30 * 24 * 3600));
        assert_eq!(
            auth.limits,
            AttemptLimitsConfig {
                window: Duration::from_secs(15 * 60),
                sign_in_per_address: 50,
                sign_in_per_email: 10,
                sign_up_per_address: 20,
                password_reset_per_address: 10,
                password_reset_per_email: 3,
                password_change_per_address: 50,
                password_change_per_user: 10,
                verification_per_address: 10,
                verification_per_user: 3,
                token_per_address: 300,
                connect_app_per_address: 50,
            }
        );
        assert_eq!(auth.limits, AttemptLimitsConfig::default());
        assert_eq!(
            config.mail.transport,
            MailTransport::Smtp {
                url: "smtp://localhost:1025".to_owned()
            }
        );
        assert_eq!(config.mail.from, "no-reply@example.com");
        assert_eq!(config.mail.retention, Duration::from_secs(30 * 24 * 3600));
        assert_eq!(
            files(&[]).unwrap(),
            FilesConfig {
                storage: FileStorage::Local {
                    dir: PathBuf::from("data/files")
                },
                max_bytes: 10 * 1024 * 1024,
                max_uploads: NonZeroUsize::new(24).unwrap(),
                max_downloads: NonZeroUsize::new(128).unwrap(),
            }
        );
        assert_eq!(config.jobs.queue, JobQueueConfig::Postgres);
        assert_eq!(
            config.jobs.dead_retention,
            Duration::from_secs(90 * 24 * 3600)
        );
        assert_eq!(
            config.workers,
            WorkersConfig {
                with_server: true,
                job_concurrency: NonZeroU32::new(8).unwrap(),
                health_port: None,
            }
        );
    }

    #[test]
    fn jobs_can_wait_in_an_sqs_standard_queue() {
        let sqs = [DATABASE, SECRET, ("JOBS_QUEUE", "sqs")];
        let url = "https://sqs.eu-west-1.amazonaws.com/123456789012/bento-jobs";

        assert!(matches!(
            config(&sqs),
            Err(ConfigError::Missing("JOBS_SQS_QUEUE_URL"))
        ));
        assert_eq!(
            config(&[sqs[0], sqs[1], sqs[2], ("JOBS_SQS_QUEUE_URL", url)])
                .unwrap()
                .jobs
                .queue,
            JobQueueConfig::Sqs {
                queue_url: url.to_owned()
            }
        );
        let fifo = config(&[
            sqs[0],
            sqs[1],
            sqs[2],
            (
                "JOBS_SQS_QUEUE_URL",
                "https://sqs.eu-west-1.amazonaws.com/1/jobs.fifo",
            ),
        ])
        .unwrap_err();
        assert!(fifo.to_string().contains("use a standard queue"), "{fifo}");
    }

    #[test]
    fn jobs_can_wait_in_a_rabbitmq_quorum_queue() {
        let rabbitmq = [DATABASE, SECRET, ("JOBS_QUEUE", "rabbitmq")];
        let url = "amqps://bento:s3cret@rabbitmq.example.com/jobs";
        let broker = ("JOBS_RABBITMQ_URL", url);

        assert!(matches!(
            config(&rabbitmq),
            Err(ConfigError::Missing("JOBS_RABBITMQ_URL"))
        ));
        assert_eq!(
            config(&[rabbitmq[0], rabbitmq[1], rabbitmq[2], broker])
                .unwrap()
                .jobs
                .queue,
            JobQueueConfig::RabbitMq {
                broker: endpoint("JOBS_RABBITMQ_URL", url),
                queue: "my-api-jobs".to_owned(),
            }
        );
        let named = config(&[
            rabbitmq[0],
            rabbitmq[1],
            rabbitmq[2],
            broker,
            ("JOBS_RABBITMQ_QUEUE", "orders-jobs"),
        ])
        .unwrap();
        assert_eq!(
            named.jobs.queue,
            JobQueueConfig::RabbitMq {
                broker: endpoint("JOBS_RABBITMQ_URL", url),
                queue: "orders-jobs".to_owned(),
            }
        );
        let shown = format!("{:?}", named.jobs);
        assert!(!shown.contains("s3cret"), "{shown}");
        let http = config(&[
            rabbitmq[0],
            rabbitmq[1],
            rabbitmq[2],
            (
                "JOBS_RABBITMQ_URL",
                "http://bento:s3cret@rabbitmq.example.com",
            ),
        ])
        .unwrap_err()
        .to_string();
        assert!(http.contains("amqp://"), "{http}");
        assert!(!http.contains("s3cret"), "{http}");
    }

    #[test]
    fn workers_can_run_apart_from_the_server_and_run_at_least_one_job() {
        let apart = config(&[
            DATABASE,
            SECRET,
            ("APP_RUN_WORKERS", "false"),
            ("JOBS_CONCURRENCY", "32"),
        ])
        .unwrap()
        .workers;
        let none = config(&[DATABASE, SECRET, ("JOBS_CONCURRENCY", "0")]).unwrap_err();

        assert_eq!(
            (apart.with_server, apart.job_concurrency.get()),
            (false, 32)
        );
        assert!(
            none.to_string()
                .starts_with("invalid value \"0\" for JOBS_CONCURRENCY"),
            "{none}"
        );
    }

    #[test]
    fn a_pool_holds_at_least_one_connection() {
        let one = config(&[DATABASE, SECRET, ("DATABASE_MAX_CONNECTIONS", "1")]).unwrap();
        assert_eq!(one.database.central.writer.max_connections.get(), 1);

        for size in ["DATABASE_MAX_CONNECTIONS", "FILES_DATABASE_MAX_CONNECTIONS"] {
            for value in ["0", "-1", "ten"] {
                let url = ("FILES_DATABASE_URL", "postgres://files/app");
                let none = config(&[DATABASE, SECRET, url, (size, value)]).unwrap_err();
                assert!(
                    none.to_string()
                        .starts_with(&format!("invalid value {value:?} for {size}")),
                    "{none}"
                );
            }
        }
    }

    /// The size of the pool of each database that a variable names.
    fn pool_sizes(vars: &[(&str, &str)]) -> Result<BTreeMap<String, u32>, ConfigError> {
        let config = config(&[&[DATABASE, SECRET], vars].concat())?;
        let named = config.named_databases().into_iter();
        Ok(named
            .map(|database| {
                let variable = database.endpoint.variable.clone();
                (variable, database.max_connections.get())
            })
            .collect())
    }

    #[test]
    fn each_database_has_a_pool_of_its_own_size_or_of_its_writers_or_of_the_central_one() {
        let sizes = |sizes: &[(&str, &str)]| {
            let urls = [
                ("DATABASE_READ_URL", "postgres://replica/app"),
                ("FILES_DATABASE_URL", "postgres://files/app"),
                ("FILES_DATABASE_READ_URL", "postgres://files-replica/app"),
                ("ORDERS_DATABASE_READ_URL", "postgres://orders-replica/app"),
            ];
            let sizes = pool_sizes(&[&urls[..], sizes].concat()).unwrap();
            [
                "DATABASE_URL",
                "DATABASE_READ_URL",
                "FILES_DATABASE_URL",
                "FILES_DATABASE_READ_URL",
                "ORDERS_DATABASE_READ_URL",
            ]
            .map(|variable| sizes[variable])
        };

        assert_eq!(sizes(&[]), [10; 5]);
        assert_eq!(sizes(&[("DATABASE_MAX_CONNECTIONS", "20")]), [20; 5]);
        assert_eq!(
            sizes(&[("DATABASE_READ_MAX_CONNECTIONS", "5")]),
            [10, 5, 10, 10, 10]
        );
        assert_eq!(
            sizes(&[("FILES_DATABASE_MAX_CONNECTIONS", "30")]),
            [10, 10, 30, 30, 10],
            "a replica is as its writer"
        );
        assert_eq!(
            sizes(&[
                ("DATABASE_MAX_CONNECTIONS", "20"),
                ("DATABASE_READ_MAX_CONNECTIONS", "5"),
                ("FILES_DATABASE_MAX_CONNECTIONS", "30"),
                ("FILES_DATABASE_READ_MAX_CONNECTIONS", "7"),
                ("ORDERS_DATABASE_READ_MAX_CONNECTIONS", "8"),
            ]),
            [20, 5, 30, 7, 8]
        );
    }

    #[test]
    fn a_size_without_its_database_is_refused_and_a_blank_one_is_unset() {
        for name in [
            "DATABASE_READ",
            "ORDERS_DATABASE",
            "ORDERS_DATABASE_READ",
            "FILES_DATABASE",
        ] {
            let (size, url) = (format!("{name}_MAX_CONNECTIONS"), format!("{name}_URL"));

            let refused = pool_sizes(&[(&size, "20"), (&url, " ")]).unwrap_err();
            assert_eq!(
                refused.to_string(),
                format!("{size} is set, but not {url}, the database whose pool it sizes")
            );
            assert_eq!(
                pool_sizes(&[(&size, " ")]).unwrap(),
                pool_sizes(&[]).unwrap()
            );
        }
    }

    #[test]
    fn two_variables_that_name_one_database_give_its_pool_one_size() {
        let own = "postgres://own/app";
        let central_too = ("ORDERS_DATABASE_URL", DATABASE.1);
        let replica_too = ("DATABASE_READ_URL", DATABASE.1);
        let (files, orders) = (("FILES_DATABASE_URL", own), ("ORDERS_DATABASE_URL", own));

        for (vars, one, size, other, other_size) in [
            (
                &[central_too, ("ORDERS_DATABASE_MAX_CONNECTIONS", "20")][..],
                "DATABASE",
                "10 (DATABASE_MAX_CONNECTIONS)",
                "ORDERS_DATABASE",
                "20 (ORDERS_DATABASE_MAX_CONNECTIONS)",
            ),
            (
                &[replica_too, ("DATABASE_READ_MAX_CONNECTIONS", "5")],
                "DATABASE",
                "10 (DATABASE_MAX_CONNECTIONS)",
                "DATABASE_READ",
                "5 (DATABASE_READ_MAX_CONNECTIONS)",
            ),
            // Even where every module has a variable of its own.
            (
                &[
                    files,
                    central_too,
                    ("ORDERS_DATABASE_MAX_CONNECTIONS", "20"),
                ],
                "DATABASE",
                "10 (DATABASE_MAX_CONNECTIONS)",
                "ORDERS_DATABASE",
                "20 (ORDERS_DATABASE_MAX_CONNECTIONS)",
            ),
            // The size that one takes from another counts as well.
            (
                &[files, orders, ("ORDERS_DATABASE_MAX_CONNECTIONS", "20")],
                "FILES_DATABASE",
                "10 (DATABASE_MAX_CONNECTIONS)",
                "ORDERS_DATABASE",
                "20 (ORDERS_DATABASE_MAX_CONNECTIONS)",
            ),
        ] {
            let refused = pool_sizes(vars).unwrap_err();
            assert_eq!(
                refused.to_string(),
                format!(
                    "{one}_URL and {other}_URL name one database, which has one pool, with two \
                     sizes: {size} and {other_size}. Set {one}_MAX_CONNECTIONS and \
                     {other}_MAX_CONNECTIONS to one number"
                )
            );
        }

        let one_size = pool_sizes(&[
            files,
            orders,
            ("FILES_DATABASE_MAX_CONNECTIONS", "20"),
            ("ORDERS_DATABASE_MAX_CONNECTIONS", "20"),
        ])
        .unwrap();
        assert_eq!(one_size["FILES_DATABASE_URL"], 20);
        assert_eq!(one_size["ORDERS_DATABASE_URL"], 20);
    }

    /// The connections that the pool of each database that a variable names
    /// keeps open.
    fn pool_minimums(vars: &[(&str, &str)]) -> Result<BTreeMap<String, u32>, ConfigError> {
        let config = config(&[&[DATABASE, SECRET], vars].concat())?;
        let named = config.named_databases().into_iter();
        Ok(named
            .map(|database| {
                let variable = database.endpoint.variable.clone();
                (variable, database.min_connections())
            })
            .collect())
    }

    #[test]
    fn each_pool_keeps_all_its_connections_open_unless_a_minimum_says_fewer() {
        let minimums = |vars: &[(&str, &str)]| {
            let urls = [
                ("DATABASE_READ_URL", "postgres://replica/app"),
                ("DATABASE_READ_MAX_CONNECTIONS", "5"),
                ("FILES_DATABASE_URL", "postgres://files/app"),
                ("FILES_DATABASE_MAX_CONNECTIONS", "30"),
                ("FILES_DATABASE_READ_URL", "postgres://files-replica/app"),
                ("ORDERS_DATABASE_READ_URL", "postgres://orders-replica/app"),
            ];
            let minimums = pool_minimums(&[&urls[..], vars].concat()).unwrap();
            [
                "DATABASE_URL",
                "DATABASE_READ_URL",
                "FILES_DATABASE_URL",
                "FILES_DATABASE_READ_URL",
                "ORDERS_DATABASE_READ_URL",
            ]
            .map(|variable| minimums[variable])
        };

        assert_eq!(minimums(&[]), [10, 5, 30, 30, 10], "each its own size");
        assert_eq!(
            minimums(&[("DATABASE_MIN_CONNECTIONS", "2")]),
            [2; 5],
            "taken as a size is"
        );
        assert_eq!(
            minimums(&[("DATABASE_MIN_CONNECTIONS", "0")]),
            [0; 5],
            "none: each opens them on first use"
        );
        assert_eq!(
            minimums(&[
                ("DATABASE_READ_MIN_CONNECTIONS", "1"),
                ("FILES_DATABASE_MIN_CONNECTIONS", "4"),
                ("ORDERS_DATABASE_READ_MIN_CONNECTIONS", "3"),
            ]),
            [10, 1, 4, 4, 3],
            "a replica keeps what its writer keeps"
        );
    }

    #[test]
    fn a_pool_keeps_open_no_more_than_it_may_hold() {
        for (vars, pool, size, minimum) in [
            (
                &[("DATABASE_MIN_CONNECTIONS", "11")][..],
                "DATABASE",
                "10 (DATABASE_MAX_CONNECTIONS)",
                "11 (DATABASE_MIN_CONNECTIONS)",
            ),
            // One that it takes from another counts as well.
            (
                &[
                    ("DATABASE_MIN_CONNECTIONS", "8"),
                    ("DATABASE_READ_URL", "postgres://replica/app"),
                    ("DATABASE_READ_MAX_CONNECTIONS", "5"),
                ],
                "DATABASE_READ",
                "5 (DATABASE_READ_MAX_CONNECTIONS)",
                "8 (DATABASE_MIN_CONNECTIONS)",
            ),
            (
                &[
                    ("FILES_DATABASE_URL", "postgres://files/app"),
                    ("FILES_DATABASE_MAX_CONNECTIONS", "4"),
                    ("FILES_DATABASE_MIN_CONNECTIONS", "5"),
                ],
                "FILES_DATABASE",
                "4 (FILES_DATABASE_MAX_CONNECTIONS)",
                "5 (FILES_DATABASE_MIN_CONNECTIONS)",
            ),
        ] {
            let refused = pool_minimums(vars).unwrap_err();
            assert_eq!(
                refused.to_string(),
                format!(
                    "{pool}_URL's pool may hold {size} connections, and would keep {minimum} \
                     open. Set {pool}_MIN_CONNECTIONS to at most its size"
                )
            );
        }

        for value in ["-1", "ten", "1.5"] {
            let refused = pool_minimums(&[("DATABASE_MIN_CONNECTIONS", value)]).unwrap_err();
            assert!(
                refused.to_string().starts_with(&format!(
                    "invalid value {value:?} for DATABASE_MIN_CONNECTIONS"
                )),
                "{refused}"
            );
        }
    }

    #[test]
    fn a_minimum_without_its_database_is_refused_and_a_blank_one_is_unset() {
        for name in [
            "DATABASE_READ",
            "ORDERS_DATABASE",
            "ORDERS_DATABASE_READ",
            "FILES_DATABASE",
        ] {
            let (minimum, url) = (format!("{name}_MIN_CONNECTIONS"), format!("{name}_URL"));

            let refused = pool_minimums(&[(&minimum, "2"), (&url, " ")]).unwrap_err();
            assert_eq!(
                refused.to_string(),
                format!(
                    "{minimum} is set, but not {url}, the database that it keeps connections \
                     open to"
                )
            );
            assert_eq!(
                pool_minimums(&[(&minimum, " ")]).unwrap(),
                pool_minimums(&[]).unwrap()
            );
        }
    }

    #[test]
    fn two_variables_that_name_one_database_give_its_pool_one_minimum() {
        let own = "postgres://own/app";
        let central_too = ("ORDERS_DATABASE_URL", DATABASE.1);
        let (files, orders) = (("FILES_DATABASE_URL", own), ("ORDERS_DATABASE_URL", own));

        for (vars, one, minimum, other, other_minimum) in [
            (
                &[central_too, ("ORDERS_DATABASE_MIN_CONNECTIONS", "2")][..],
                "DATABASE",
                "all 10 (DATABASE_MAX_CONNECTIONS)",
                "ORDERS_DATABASE",
                "2 (ORDERS_DATABASE_MIN_CONNECTIONS)",
            ),
            // The minimum that one takes from another counts as well.
            (
                &[
                    files,
                    orders,
                    ("DATABASE_MIN_CONNECTIONS", "3"),
                    ("ORDERS_DATABASE_MIN_CONNECTIONS", "2"),
                ],
                "FILES_DATABASE",
                "3 (DATABASE_MIN_CONNECTIONS)",
                "ORDERS_DATABASE",
                "2 (ORDERS_DATABASE_MIN_CONNECTIONS)",
            ),
        ] {
            let refused = pool_minimums(vars).unwrap_err();
            assert_eq!(
                refused.to_string(),
                format!(
                    "{one}_URL and {other}_URL name one database, which has one pool, with two \
                     minimums: {minimum} and {other_minimum}. Set {one}_MIN_CONNECTIONS and \
                     {other}_MIN_CONNECTIONS to one number"
                )
            );
        }

        // The same number, however it is set.
        let one_minimum =
            pool_minimums(&[central_too, ("ORDERS_DATABASE_MIN_CONNECTIONS", "10")]).unwrap();
        assert_eq!(one_minimum["DATABASE_URL"], 10);
        assert_eq!(one_minimum["ORDERS_DATABASE_URL"], 10);
    }

    #[test]
    fn a_callers_reads_follow_their_writes_for_whole_seconds_or_not_at_all() {
        let set = config(&[DATABASE, SECRET, ("DATABASE_READ_YOUR_WRITES_SECS", "30")]).unwrap();
        let off = config(&[DATABASE, SECRET, ("DATABASE_READ_YOUR_WRITES_SECS", "0")]).unwrap();

        assert_eq!(set.database.read_your_writes, Duration::from_secs(30));
        assert_eq!(off.database.read_your_writes, Duration::ZERO);
        for value in ["-1", "1.5", "5s"] {
            let err =
                config(&[DATABASE, SECRET, ("DATABASE_READ_YOUR_WRITES_SECS", value)]).unwrap_err();
            assert!(
                err.to_string().starts_with(&format!(
                    "invalid value {value:?} for DATABASE_READ_YOUR_WRITES_SECS"
                )),
                "{err}"
            );
        }
    }

    #[test]
    fn serve_drains_and_work_serves_probes_only_when_told_to() {
        let defaults = config(&[DATABASE, SECRET]).unwrap();
        let set = config(&[
            DATABASE,
            SECRET,
            ("APP_SHUTDOWN_DELAY_SECS", "5"),
            ("APP_HEALTH_PORT", "8081"),
        ])
        .unwrap();
        let bad_delay = config(&[DATABASE, SECRET, ("APP_SHUTDOWN_DELAY_SECS", "-1")]).unwrap_err();

        assert_eq!(defaults.http.shutdown_delay, Duration::ZERO);
        assert_eq!(defaults.workers.health_port, None);
        assert_eq!(set.http.shutdown_delay, Duration::from_secs(5));
        assert_eq!(set.workers.health_port, Some(8081));
        for value in ["0", "70000", "bad"] {
            let error = config(&[DATABASE, SECRET, ("APP_HEALTH_PORT", value)]).unwrap_err();
            assert!(
                matches!(error, ConfigError::Invalid { name: "APP_HEALTH_PORT", value: ref invalid, .. } if invalid == value),
                "{error}"
            );
        }
        assert!(
            bad_delay
                .to_string()
                .starts_with("invalid value \"-1\" for APP_SHUTDOWN_DELAY_SECS"),
            "{bad_delay}"
        );
    }

    #[test]
    fn the_write_timeout_is_set_or_turned_off() {
        let limit = |value| {
            let set = [DATABASE, SECRET, ("APP_WRITE_TIMEOUT_SECS", value)];
            config(&set).unwrap().http.write_timeout
        };

        assert_eq!(limit("7"), Some(Duration::from_secs(7)));
        assert_eq!(limit("0"), None);
    }

    #[test]
    fn the_header_read_timeout_and_connection_cap_are_set_or_turned_off() {
        let set = config(&[
            DATABASE,
            SECRET,
            ("APP_HEADER_READ_TIMEOUT_SECS", "5"),
            ("APP_MAX_CONNECTIONS", "64"),
        ])
        .unwrap();
        assert_eq!(set.http.header_read_timeout, Some(Duration::from_secs(5)));
        assert_eq!(set.http.max_connections.get(), 64);

        // 0 turns the header-read timeout off.
        let off = config(&[DATABASE, SECRET, ("APP_HEADER_READ_TIMEOUT_SECS", "0")]).unwrap();
        assert_eq!(off.http.header_read_timeout, None);

        // The connection cap must be a positive number: 0 and other
        // non-positive values are refused rather than blocking every
        // connection.
        for value in ["0", "-1", "bad"] {
            let error = config(&[DATABASE, SECRET, ("APP_MAX_CONNECTIONS", value)]).unwrap_err();
            assert!(
                matches!(error, ConfigError::Invalid { name: "APP_MAX_CONNECTIONS", value: ref invalid, .. } if invalid == value),
                "{error}"
            );
        }

        // A value above the connection semaphore's limit is refused here,
        // rather than left to panic as the server starts.
        let too_many = ((usize::MAX >> 3) + 1).to_string();
        let error =
            config(&[DATABASE, SECRET, ("APP_MAX_CONNECTIONS", too_many.as_str())]).unwrap_err();
        assert!(
            matches!(
                error,
                ConfigError::Invalid {
                    name: "APP_MAX_CONNECTIONS",
                    ..
                }
            ),
            "{error}"
        );
    }

    #[test]
    fn a_process_carries_one_upload_and_one_download_at_once_or_more() {
        let uploads = files(&[("FILES_MAX_UPLOADS", "3")]).unwrap();
        assert_eq!(uploads.max_uploads.get(), 3);
        let downloads = files(&[("FILES_MAX_DOWNLOADS", "3")]).unwrap();
        assert_eq!(downloads.max_downloads.get(), 3);
        // The last is more than a semaphore holds.
        let too_many = ((usize::MAX >> 3) + 1).to_string();
        for setting in ["FILES_MAX_UPLOADS", "FILES_MAX_DOWNLOADS"] {
            for value in ["0", "-1", "many", &too_many] {
                let error = files(&[(setting, value)]).unwrap_err();
                assert!(
                    matches!(error, ConfigError::Invalid { name, .. } if name == setting),
                    "{setting}={value}: {error}"
                );
            }
        }
    }

    #[test]
    fn retention_periods_are_whole_days_from_one_to_ten_years() {
        let longer = config(&[
            DATABASE,
            SECRET,
            ("AUTH_TOKEN_RETENTION_DAYS", "1"),
            ("MAIL_RETENTION_DAYS", "365"),
            ("JOBS_DEAD_RETENTION_DAYS", "3650"),
        ])
        .unwrap();
        let AuthConfig::Builtin(auth) = &longer.auth else {
            panic!("this server keeps the accounts by default");
        };
        let days = |days: u64| Duration::from_secs(days * 24 * 3600);
        assert_eq!(auth.token_retention, days(1));
        assert_eq!(longer.mail.retention, days(365));
        assert_eq!(longer.jobs.dead_retention, days(3650));

        for name in [
            "AUTH_TOKEN_RETENTION_DAYS",
            "MAIL_RETENTION_DAYS",
            "JOBS_DEAD_RETENTION_DAYS",
        ] {
            for value in ["0", "3651", "-1", "a week", "4294967296"] {
                let err = config(&[DATABASE, SECRET, (name, value)]).unwrap_err();
                assert!(
                    err.to_string()
                        .starts_with(&format!("invalid value {value:?} for {name}")),
                    "{err}"
                );
            }
        }
    }

    #[test]
    fn every_module_uses_the_central_database_and_no_cache_by_default() {
        let config = config(&[DATABASE, SECRET]).unwrap();

        let central = database("DATABASE_URL", "postgres://central/app");
        assert_eq!(
            config.database.central,
            endpoints(central.clone(), central.clone())
        );
        for name in ["orders", "files"] {
            assert_eq!(
                *module(&config, name),
                ModuleConfig {
                    database: endpoints(central.clone(), central.clone()),
                    cache: None,
                }
            );
        }
    }

    #[test]
    fn modules_read_from_the_central_replica_unless_they_have_their_own_database() {
        let config = config(&[
            DATABASE,
            SECRET,
            ("DATABASE_READ_URL", "postgres://replica/app"),
            ("FILES_DATABASE_URL", "postgres://files/app"),
        ])
        .unwrap();

        assert_eq!(
            module(&config, "orders").database,
            endpoints(
                database("DATABASE_URL", "postgres://central/app"),
                database("DATABASE_READ_URL", "postgres://replica/app"),
            )
        );
        // The central replica copies the central database, not this one.
        let files = database("FILES_DATABASE_URL", "postgres://files/app");
        assert_eq!(
            module(&config, "files").database,
            endpoints(files.clone(), files)
        );
    }

    #[test]
    fn a_module_may_have_its_own_replica_of_either_database() {
        let config = config(&[
            DATABASE,
            SECRET,
            ("ORDERS_DATABASE_READ_URL", "postgres://orders-replica/app"),
            ("FILES_DATABASE_URL", "postgres://files/app"),
            ("FILES_DATABASE_READ_URL", "postgres://files-replica/app"),
        ])
        .unwrap();

        assert_eq!(
            module(&config, "orders").database,
            endpoints(
                database("DATABASE_URL", "postgres://central/app"),
                database("ORDERS_DATABASE_READ_URL", "postgres://orders-replica/app"),
            )
        );
        assert_eq!(
            module(&config, "files").database,
            endpoints(
                database("FILES_DATABASE_URL", "postgres://files/app"),
                database("FILES_DATABASE_READ_URL", "postgres://files-replica/app"),
            )
        );
    }

    /// Each has one pool, which goes by the variable.
    #[test]
    fn a_database_goes_by_the_central_variable_or_the_first_by_the_alphabet() {
        let databases = |vars: &[(&str, &str)]| -> Vec<Endpoint> {
            let config = config(&[&[DATABASE, SECRET], vars].concat()).unwrap();
            let databases = config.databases().into_iter();
            databases
                .map(|database| database.endpoint.clone())
                .collect()
        };
        let (central, replica) = (DATABASE.1, "postgres://replica/app");
        let own = "postgres://own/app";

        assert_eq!(databases(&[]), [endpoint("DATABASE_URL", central)]);
        assert_eq!(
            databases(&[
                ("DATABASE_READ_URL", replica),
                ("FILES_DATABASE_URL", central),
                ("FILES_DATABASE_READ_URL", replica),
            ]),
            [
                endpoint("DATABASE_URL", central),
                endpoint("DATABASE_READ_URL", replica)
            ],
        );
        // No module uses the central one.
        assert_eq!(
            databases(&[("ORDERS_DATABASE_URL", own), ("FILES_DATABASE_URL", own)]),
            [endpoint("FILES_DATABASE_URL", own)],
        );
        // None through the central variable, which names it all the same.
        assert_eq!(
            databases(&[
                ("ORDERS_DATABASE_URL", own),
                ("FILES_DATABASE_URL", central)
            ]),
            [
                endpoint("DATABASE_URL", central),
                endpoint("ORDERS_DATABASE_URL", own)
            ],
        );
    }

    #[test]
    fn modules_use_the_central_cache_unless_they_have_their_own() {
        let config = config(&[
            DATABASE,
            SECRET,
            ("CACHE_URL", "redis://central:6379"),
            ("CACHE_READ_URL", "redis://replica:6379"),
            ("FILES_CACHE_URL", "redis://files:6379"),
        ])
        .unwrap();

        let central = endpoints(
            endpoint("CACHE_URL", "redis://central:6379"),
            endpoint("CACHE_READ_URL", "redis://replica:6379"),
        );
        assert_eq!(config.cache, Some(central.clone()));
        assert_eq!(module(&config, "orders").cache, Some(central));
        let files = endpoint("FILES_CACHE_URL", "redis://files:6379");
        assert_eq!(
            module(&config, "files").cache,
            Some(endpoints(files.clone(), files))
        );
    }

    #[test]
    fn a_cache_replica_needs_a_cache() {
        let err = config(&[DATABASE, SECRET, ("CACHE_READ_URL", "redis://replica")]).unwrap_err();
        assert_eq!(
            err.to_string(),
            "CACHE_READ_URL is set, but not CACHE_URL: a cache's replica needs the cache it copies"
        );

        let err = config(&[
            DATABASE,
            SECRET,
            ("FILES_CACHE_READ_URL", "redis://replica"),
        ])
        .unwrap_err();
        assert!(
            err.to_string()
                .starts_with("FILES_CACHE_READ_URL is set, but not FILES_CACHE_URL or CACHE_URL"),
            "{err}"
        );

        let config = config(&[
            DATABASE,
            SECRET,
            ("CACHE_URL", "redis://central"),
            ("FILES_CACHE_READ_URL", "redis://replica"),
        ])
        .unwrap();
        assert_eq!(
            module(&config, "files").cache,
            Some(endpoints(
                endpoint("CACHE_URL", "redis://central"),
                endpoint("FILES_CACHE_READ_URL", "redis://replica"),
            ))
        );
    }

    #[test]
    fn s3_storage_needs_a_bucket() {
        const S3: (&str, &str) = ("FILES_STORAGE", "s3");
        assert!(matches!(
            files(&[S3]),
            Err(ConfigError::Missing("FILES_S3_BUCKET"))
        ));

        let files = files(&[
            S3,
            ("FILES_S3_BUCKET", "uploads"),
            ("FILES_S3_ENDPOINT", "http://localhost:9090"),
        ])
        .unwrap();
        assert_eq!(
            files.storage,
            FileStorage::S3(S3Config {
                bucket: "uploads".to_owned(),
                prefix: String::new(),
                endpoint: Some("http://localhost:9090".to_owned()),
            })
        );
    }

    #[test]
    fn missing_required_variables_are_errors() {
        assert!(matches!(
            config(&[SECRET]),
            Err(ConfigError::Missing("DATABASE_URL"))
        ));
        // Not missing here: `migrate` needs no secret, and the commands
        // that do check it when they wire the modules.
        let without_secret = config(&[("DATABASE_URL", "postgres://x")]).unwrap();
        let AuthConfig::Builtin(auth) = without_secret.auth else {
            panic!("this server keeps the accounts by default");
        };
        assert_eq!(auth.jwt_secret, None);
    }

    #[test]
    fn an_identity_provider_needs_its_issuer_and_audience_and_no_secret() {
        const PROVIDER: (&str, &str) = ("AUTH_PROVIDER", "oidc");
        const ISSUER: (&str, &str) = ("AUTH_OIDC_ISSUER", "https://issuer.example/");
        const AUDIENCE: (&str, &str) = ("AUTH_OIDC_AUDIENCE", "https://api.example");
        assert!(matches!(
            config(&[DATABASE, PROVIDER, AUDIENCE]),
            Err(ConfigError::Missing("AUTH_OIDC_ISSUER"))
        ));
        assert!(matches!(
            config(&[DATABASE, PROVIDER, ISSUER]),
            Err(ConfigError::Missing("AUTH_OIDC_AUDIENCE"))
        ));
        assert!(matches!(
            config(&[DATABASE, PROVIDER, ISSUER, ("AUTH_OIDC_AUDIENCE", " ")]),
            Err(ConfigError::Missing("AUTH_OIDC_AUDIENCE"))
        ));

        // A blank claim is unset: it has its default.
        let config = config(&[
            DATABASE,
            PROVIDER,
            ISSUER,
            AUDIENCE,
            ("AUTH_OIDC_NAME_CLAIM", ""),
        ])
        .unwrap();

        let AuthConfig::Oidc(oidc) = config.auth else {
            panic!("an identity provider keeps the accounts");
        };
        assert_eq!(
            oidc,
            OidcConfig {
                issuer: "https://issuer.example/".to_owned(),
                audience: "https://api.example".to_owned(),
                audience_claim: "aud".to_owned(),
                subject_claim: "sub".to_owned(),
                email_claim: "email".to_owned(),
                email_verified_claim: "email_verified".to_owned(),
                email_always_verified: false,
                name_claim: "name".to_owned(),
                jwks_url: None,
                required_claim: None,
            }
        );
    }

    #[test]
    fn the_claims_of_a_providers_tokens_can_be_named() {
        let config = config(&[
            DATABASE,
            ("AUTH_PROVIDER", "OIDC"),
            (
                "AUTH_OIDC_ISSUER",
                "https://cognito-idp.eu-west-1.amazonaws.com/pool",
            ),
            ("AUTH_OIDC_AUDIENCE", "client"),
            ("AUTH_OIDC_AUDIENCE_CLAIM", "client_id"),
            ("AUTH_OIDC_SUBJECT_CLAIM", "uid"),
            ("AUTH_OIDC_EMAIL_CLAIM", "https://example.com/email"),
            (
                "AUTH_OIDC_EMAIL_VERIFIED_CLAIM",
                "https://example.com/email_verified",
            ),
            ("AUTH_OIDC_EMAIL_ALWAYS_VERIFIED", "TRUE"),
            ("AUTH_OIDC_NAME_CLAIM", "nickname"),
            ("AUTH_OIDC_JWKS_URL", "https://keys.example/jwks"),
        ])
        .unwrap();

        let AuthConfig::Oidc(oidc) = config.auth else {
            panic!("an identity provider keeps the accounts");
        };
        assert_eq!(oidc.audience_claim, "client_id");
        assert_eq!(oidc.subject_claim, "uid");
        assert_eq!(oidc.email_claim, "https://example.com/email");
        assert_eq!(
            oidc.email_verified_claim,
            "https://example.com/email_verified"
        );
        assert!(oidc.email_always_verified);
        assert_eq!(oidc.name_claim, "nickname");
        assert_eq!(oidc.jwks_url.as_deref(), Some("https://keys.example/jwks"));
    }

    #[test]
    fn a_required_claim_is_a_claim_and_its_value_and_is_never_half_set() {
        let read = |value: &'static str| {
            config(&[
                DATABASE,
                ("AUTH_PROVIDER", "oidc"),
                ("AUTH_OIDC_ISSUER", "https://issuer.example/"),
                ("AUTH_OIDC_AUDIENCE", "https://api.example"),
                ("AUTH_OIDC_REQUIRED_CLAIM", value),
            ])
            .map(|config| match config.auth {
                AuthConfig::Oidc(oidc) => oidc.required_claim,
                AuthConfig::Builtin(_) => panic!("an identity provider keeps the accounts"),
            })
        };

        for (value, claim, wanted) in [
            ("tenant=employees", "tenant", "employees"),
            ("cognito:groups=employees", "cognito:groups", "employees"),
            (
                "https://example.com/employee=true",
                "https://example.com/employee",
                "true",
            ),
            ("tenant=a=b", "tenant", "a=b"),
            (" tenant = the employees ", "tenant", "the employees"),
        ] {
            let required = read(value).unwrap().expect("a claim");

            assert_eq!(required.claim, claim, "{value}");
            assert_eq!(required.value, wanted, "{value}");
        }
        for value in [
            "",
            " ",
            "tenant",
            "employees ",
            "=",
            "tenant=",
            "= employees",
        ] {
            let err = read(value).unwrap_err().to_string();

            assert!(err.contains("AUTH_OIDC_REQUIRED_CLAIM"), "{value:?}: {err}");
            assert!(err.contains("`tenant=employees`"), "{value:?}: {err}");
        }
    }

    #[test]
    fn whether_a_provider_confirms_every_address_is_true_or_false() {
        let read = |value: &'static str| {
            config(&[
                DATABASE,
                ("AUTH_PROVIDER", "oidc"),
                ("AUTH_OIDC_ISSUER", "https://issuer.example/"),
                ("AUTH_OIDC_AUDIENCE", "https://api.example"),
                ("AUTH_OIDC_EMAIL_ALWAYS_VERIFIED", value),
            ])
            .map(|config| match config.auth {
                AuthConfig::Oidc(oidc) => oidc.email_always_verified,
                AuthConfig::Builtin(_) => panic!("an identity provider keeps the accounts"),
            })
        };

        assert!(read("true").unwrap());
        assert!(!read("false").unwrap());
        assert!(!read(" ").unwrap(), "blank is unset: off");
        assert!(matches!(
            read("yes"),
            Err(ConfigError::Invalid {
                name: "AUTH_OIDC_EMAIL_ALWAYS_VERIFIED",
                ..
            })
        ));
    }

    #[test]
    fn ses_needs_no_key_and_may_name_a_region_and_a_configuration_set() {
        let ses = |vars: &[(&str, &str)]| {
            let mut all = vec![DATABASE, SECRET, ("MAIL_TRANSPORT", "SES")];
            all.extend_from_slice(vars);
            config(&all).unwrap().mail.transport
        };

        assert_eq!(ses(&[]), MailTransport::Ses(MailSesConfig::default()));
        assert_eq!(
            ses(&[
                ("MAIL_SES_REGION", "eu-west-1"),
                ("MAIL_SES_CONFIGURATION_SET", "transactional"),
            ]),
            MailTransport::Ses(MailSesConfig {
                region: Some("eu-west-1".to_owned()),
                configuration_set: Some("transactional".to_owned()),
            })
        );
        assert_eq!(
            ses(&[("MAIL_SES_REGION", " "), ("MAIL_SES_CONFIGURATION_SET", "")]),
            MailTransport::Ses(MailSesConfig::default()),
            "a blank setting is unset"
        );
        let err = config(&[DATABASE, SECRET, ("MAIL_TRANSPORT", "pigeon")]).unwrap_err();
        assert!(err.to_string().contains("`ses`"), "{err}");
    }

    #[test]
    fn an_email_provider_needs_an_api_key() {
        const KEY: (&str, &str) = ("MAIL_API_KEY", "key-123");
        for transport in ["mailchimp", "sendgrid", "postmark", "resend", "mailgun"] {
            let err = config(&[
                DATABASE,
                SECRET,
                ("MAIL_TRANSPORT", transport),
                ("MAIL_MAILGUN_DOMAIN", "mg.example.com"),
            ])
            .unwrap_err();
            assert!(
                matches!(err, ConfigError::Missing("MAIL_API_KEY")),
                "{transport}: {err}"
            );
        }
        assert!(matches!(
            config(&[DATABASE, SECRET, ("MAIL_TRANSPORT", "mailgun"), KEY]),
            Err(ConfigError::Missing("MAIL_MAILGUN_DOMAIN"))
        ));

        let api = |vars: &[(&str, &str)]| {
            let mut all = vec![DATABASE, SECRET, KEY];
            all.extend_from_slice(vars);
            match config(&all).unwrap().mail.transport {
                MailTransport::Api(api) => api,
                other => panic!("not an API: {other:?}"),
            }
        };
        assert_eq!(
            api(&[
                ("MAIL_TRANSPORT", "Mailgun"),
                ("MAIL_MAILGUN_DOMAIN", "mg.example.com"),
                ("MAIL_API_URL", "https://api.eu.mailgun.net"),
            ]),
            MailApiConfig {
                provider: MailProvider::Mailgun {
                    domain: "mg.example.com".to_owned()
                },
                api_key: "key-123".to_owned(),
                api_url: Some("https://api.eu.mailgun.net".to_owned()),
            }
        );
        assert_eq!(
            api(&[("MAIL_TRANSPORT", "postmark")]).provider,
            MailProvider::Postmark {
                message_stream: "outbound".to_owned()
            }
        );
        assert_eq!(
            api(&[
                ("MAIL_TRANSPORT", "postmark"),
                ("MAIL_POSTMARK_STREAM", "notices")
            ])
            .provider,
            MailProvider::Postmark {
                message_stream: "notices".to_owned()
            }
        );
        assert_eq!(
            api(&[("MAIL_TRANSPORT", "sendgrid")]).api_url,
            None,
            "each API has a usual address"
        );
    }

    const OTLP: (&str, &str) = ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://localhost:4318");

    #[test]
    fn nothing_is_exported_until_an_endpoint_is_set() {
        let config = config(&[DATABASE, SECRET]).unwrap();

        assert_eq!(
            config.telemetry,
            TelemetryConfig {
                otel: None,
                sentry: None,
            }
        );
        let config = self::config(&[DATABASE, SECRET, ("OTEL_EXPORTER_OTLP_PROTOCOL", "grpc")]);
        assert!(config.is_ok(), "unused, its settings do not matter");
    }

    #[test]
    fn an_endpoint_exports_every_signal() {
        let config = config(&[DATABASE, SECRET, OTLP]).unwrap();

        assert_eq!(
            config.telemetry.otel,
            Some(OtelConfig {
                service_name: None,
                traces: true,
                metrics: true,
                logs: true,
                propagators: Propagators {
                    trace_context: true,
                    baggage: true,
                },
            })
        );
    }

    #[test]
    fn each_signal_can_be_exported_or_not_on_its_own() {
        let signals = |vars: &[(&str, &str)]| {
            let mut all = vec![DATABASE, SECRET];
            all.extend_from_slice(vars);
            config(&all)
                .unwrap()
                .telemetry
                .otel
                .map(|otel| (otel.traces, otel.metrics, otel.logs))
        };

        assert_eq!(
            signals(&[(
                "OTEL_EXPORTER_OTLP_TRACES_ENDPOINT",
                "https://otlp.example.com/v1/traces"
            )]),
            Some((true, false, false))
        );
        assert_eq!(
            signals(&[("OTEL_METRICS_EXPORTER", "otlp")]),
            Some((false, true, false)),
            "`otlp` exports to the default endpoint"
        );
        assert_eq!(
            signals(&[
                OTLP,
                ("OTEL_METRICS_EXPORTER", "none"),
                ("OTEL_LOGS_EXPORTER", "NONE")
            ]),
            Some((true, false, false))
        );
        assert_eq!(
            signals(&[
                OTLP,
                ("OTEL_TRACES_EXPORTER", "none"),
                ("OTEL_METRICS_EXPORTER", "none"),
                ("OTEL_LOGS_EXPORTER", "none"),
            ]),
            None
        );
        for value in ["true", "TRUE", " True "] {
            assert_eq!(
                signals(&[OTLP, ("OTEL_SDK_DISABLED", value)]),
                None,
                "{value}"
            );
        }
        for value in ["false", "", "  "] {
            assert!(
                signals(&[OTLP, ("OTEL_SDK_DISABLED", value)]).is_some(),
                "{value:?}"
            );
        }
    }

    #[test]
    fn opentelemetry_reads_the_service_name_and_the_propagators() {
        let otel = |vars: &[(&str, &str)]| {
            let mut all = vec![DATABASE, SECRET, OTLP];
            all.extend_from_slice(vars);
            config(&all).unwrap().telemetry.otel.unwrap()
        };

        assert_eq!(
            otel(&[("OTEL_SERVICE_NAME", "orders-eu")])
                .service_name
                .as_deref(),
            Some("orders-eu")
        );
        for (value, trace_context, baggage) in [
            ("tracecontext", true, false),
            ("baggage, TraceContext", true, true),
            ("none", false, false),
        ] {
            assert_eq!(
                otel(&[("OTEL_PROPAGATORS", value)]).propagators,
                Propagators {
                    trace_context,
                    baggage
                },
                "{value}"
            );
        }
    }

    #[test]
    fn samplers_are_checked_as_the_sdk_reads_them() {
        let with = |vars: &[(&str, &str)]| {
            let mut all = vec![DATABASE, SECRET, OTLP];
            all.extend_from_slice(vars);
            config(&all)
        };

        for vars in [
            &[
                ("OTEL_TRACES_SAMPLER", "parentbased_traceidratio"),
                ("OTEL_TRACES_SAMPLER_ARG", "0.1"),
            ][..],
            &[
                ("OTEL_TRACES_SAMPLER", "traceidratio"),
                ("OTEL_TRACES_SAMPLER_ARG", "1"),
            ],
            &[("OTEL_TRACES_SAMPLER", "always_off")],
            // Without traces, nothing reads the sampler.
            &[
                ("OTEL_TRACES_EXPORTER", "none"),
                ("OTEL_TRACES_SAMPLER", "sometimes"),
            ],
        ] {
            assert!(with(vars).is_ok(), "{vars:?}");
        }
        for arg in [None, Some("10%"), Some("1.5"), Some("-0.1"), Some(" 0.1")] {
            let mut vars = vec![("OTEL_TRACES_SAMPLER", "parentbased_traceidratio")];
            vars.extend(arg.map(|arg| ("OTEL_TRACES_SAMPLER_ARG", arg)));

            let err = with(&vars).unwrap_err();

            assert!(
                matches!(&err, ConfigError::Invalid { name, .. } if *name == "OTEL_TRACES_SAMPLER_ARG"),
                "{arg:?}: {err}"
            );
        }
    }

    #[test]
    fn otlp_settings_that_cannot_work_stop_the_server() {
        let refused = |vars: &[(&str, &str)]| {
            let mut all = vec![DATABASE, SECRET, OTLP];
            all.extend_from_slice(vars);
            config(&all).unwrap_err()
        };

        for (name, value) in [
            ("OTEL_EXPORTER_OTLP_PROTOCOL", "grpc"),
            ("OTEL_EXPORTER_OTLP_LOGS_PROTOCOL", "http/json"),
            ("OTEL_EXPORTER_OTLP_COMPRESSION", "zstd"),
            ("OTEL_EXPORTER_OTLP_TRACES_TIMEOUT", "10s"),
            // The SDK reads them untrimmed, and would ignore these.
            ("OTEL_EXPORTER_OTLP_TIMEOUT", " 5000 "),
            ("OTEL_EXPORTER_OTLP_COMPRESSION", " gzip "),
            (
                "OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE",
                "deltas",
            ),
            ("OTEL_TRACES_EXPORTER", "zipkin"),
            ("OTEL_PROPAGATORS", "tracecontext,b3"),
            ("OTEL_SDK_DISABLED", "yes"),
            ("OTEL_TRACES_SAMPLER", "ParentBased_TraceIdRatio"),
            ("OTEL_TRACES_SAMPLER", "xray"),
        ] {
            let err = refused(&[(name, value)]);
            assert!(
                matches!(&err, ConfigError::Invalid { name: n, .. } if *n == name),
                "{name}={value}: {err}"
            );
        }
        for (name, value, reason) in [
            ("OTEL_EXPORTER_OTLP_HEADERS", "api-key:s3cr3t", "has no `=`"),
            ("OTEL_EXPORTER_OTLP_HEADERS", "a=1,=s3cr3t", "no valid name"),
            (
                "OTEL_EXPORTER_OTLP_HEADERS",
                "bad name=s3cr3t",
                "no valid name",
            ),
            (
                "OTEL_EXPORTER_OTLP_TRACES_HEADERS",
                "x=s3cr3t%2",
                "two hex digits",
            ),
            (
                "OTEL_EXPORTER_OTLP_METRICS_HEADERS",
                "x=s3cr3t%0A",
                "cannot carry",
            ),
            (
                "OTEL_EXPORTER_OTLP_LOGS_HEADERS",
                "x=s3cr3t\u{e9}",
                "cannot carry",
            ),
            ("OTEL_EXPORTER_OTLP_HEADERS", "api-key=", "no value"),
        ] {
            let err = refused(&[(name, value)]);
            assert!(
                matches!(&err, ConfigError::InvalidSecret { name: n, reason: r } if *n == name && r.contains(reason)),
                "{name}={value}: {err}"
            );
            assert!(!err.to_string().contains("s3cr3t"), "{err}");
        }
        for (name, value) in [
            ("OTEL_EXPORTER_OTLP_PROTOCOL", "http/protobuf"),
            ("OTEL_EXPORTER_OTLP_COMPRESSION", "GZIP"),
            ("OTEL_EXPORTER_OTLP_TIMEOUT", "5000"),
            ("OTEL_EXPORTER_OTLP_METRICS_TEMPORALITY_PREFERENCE", "Delta"),
        ] {
            let mut all = vec![DATABASE, SECRET, OTLP];
            all.push((name, value));
            assert!(config(&all).is_ok(), "{name}={value}");
        }

        let off = config(&[
            DATABASE,
            SECRET,
            OTLP,
            ("OTEL_SDK_DISABLED", "true"),
            ("OTEL_EXPORTER_OTLP_PROTOCOL", "grpc"),
        ]);
        assert!(off.is_ok(), "turned off, its settings do not matter");
    }

    #[test]
    fn credentials_go_over_http_only_on_this_machine() {
        let otlp = |vars: &[(&str, &str)]| {
            let mut all = vec![DATABASE, SECRET];
            all.extend_from_slice(vars);
            config(&all)
        };
        let key = ("OTEL_EXPORTER_OTLP_HEADERS", "x-honeycomb-team=s3cr3t");

        let err = otlp(&[
            ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://otlp.example.com"),
            key,
        ])
        .unwrap_err();
        assert!(
            matches!(
                &err,
                ConfigError::InvalidSecret {
                    name: "OTEL_EXPORTER_OTLP_ENDPOINT",
                    ..
                }
            ),
            "{err}"
        );
        assert!(!err.to_string().contains("s3cr3t"), "{err}");
        assert!(
            otlp(&[(
                "OTEL_EXPORTER_OTLP_LOGS_ENDPOINT",
                "http://user:s3cr3t@otlp.example.com/v1/logs"
            )])
            .is_err(),
            "a password in the URL"
        );
        assert!(
            otlp(&[
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "https://otlp.example.com"),
                (
                    "OTEL_EXPORTER_OTLP_METRICS_ENDPOINT",
                    "http://otlp.example.com/v1/metrics"
                ),
                key,
            ])
            .is_err(),
            "a signal's own endpoint"
        );

        for vars in [
            vec![
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "https://otlp.example.com"),
                key,
            ],
            vec![
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://localhost:4318"),
                key,
            ],
            vec![
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://127.0.0.1:4318"),
                key,
            ],
            vec![("OTEL_EXPORTER_OTLP_ENDPOINT", "http://[::1]:4318"), key],
            // A collector that takes no key, such as a sidecar.
            vec![("OTEL_EXPORTER_OTLP_ENDPOINT", "http://collector:4318")],
            // The signal's own headers, here none, replace the shared ones.
            vec![
                ("OTEL_EXPORTER_OTLP_ENDPOINT", "http://collector:4318"),
                key,
                ("OTEL_METRICS_EXPORTER", "none"),
                ("OTEL_LOGS_EXPORTER", "none"),
                ("OTEL_EXPORTER_OTLP_TRACES_HEADERS", ""),
            ],
        ] {
            assert!(otlp(&vars).is_ok(), "{vars:?}");
        }
    }

    #[test]
    fn passwords_go_over_plain_smtp_and_amqp_only_on_this_machine() {
        let smtp = |url| config(&[DATABASE, SECRET, ("MAIL_SMTP_URL", url)]);
        let amqp = |url| {
            config(&[
                DATABASE,
                SECRET,
                ("JOBS_QUEUE", "rabbitmq"),
                ("JOBS_RABBITMQ_URL", url),
            ])
        };

        for (name, refused, advice) in [
            (
                "MAIL_SMTP_URL",
                smtp("smtp://user:secret@smtp.example.com:587"),
                "?tls=required",
            ),
            // It falls back to plain text when STARTTLS is not offered,
            // which whoever is on the way can make sure of.
            (
                "MAIL_SMTP_URL",
                smtp("smtp://user:secret@smtp.example.com:587?tls=opportunistic"),
                "?tls=required",
            ),
            // The clients read the scheme in any case.
            (
                "MAIL_SMTP_URL",
                smtp("SMTP://user:secret@smtp.example.com:587"),
                "smtps://",
            ),
            // A password alone, which lettre sends with an empty user name,
            // to a private address: another machine, on a network that can
            // be read.
            (
                "MAIL_SMTP_URL",
                smtp("smtp://:secret@10.0.0.25"),
                "smtps://",
            ),
            (
                "JOBS_RABBITMQ_URL",
                amqp("amqp://user:secret@rabbitmq.example.com"),
                "amqps://",
            ),
            // A compose service's name is another machine too.
            (
                "JOBS_RABBITMQ_URL",
                amqp("amqp://:secret@rabbitmq"),
                "amqps://",
            ),
        ] {
            let err = refused.expect_err("a password in clear to another machine");
            assert!(
                matches!(&err, ConfigError::InvalidSecret { name: n, reason } if *n == name && reason.contains(advice)),
                "{name}: {err}"
            );
            assert!(!err.to_string().contains(":secret@"), "{err}");
        }

        for url in [
            "smtps://user:secret@smtp.example.com:465",
            "smtp://user:secret@smtp.example.com:587?tls=required",
            "smtp://user:secret@localhost:1025",
            "smtp://user:secret@LOCALHOST:1025",
            "smtp://user:secret@127.0.0.1:1025",
            "smtp://user:secret@[::1]:1025",
            // No password, nothing secret: a relay that trusts the network.
            "smtp://user@smtp.example.com:25",
            "smtp://smtp.example.com:25",
        ] {
            assert!(smtp(url).is_ok(), "{url}");
        }
        for url in [
            "amqps://user:secret@rabbitmq.example.com/jobs",
            "amqp://user:secret@localhost:5672",
            "amqp://user:secret@LOCALHOST:5672",
            "amqp://user:secret@127.0.0.1:5672",
            "amqp://user:secret@[::1]:5672",
            // A user name alone: lapin sends the password `guest`.
            "amqp://user@rabbitmq.example.com",
            // No host: lapin connects to localhost.
            "amqp://user:secret@",
            "amqp://user:secret@:5672",
        ] {
            assert!(amqp(url).is_ok(), "{url}");
        }
        // Not read unless SMTP sends the email.
        assert!(
            config(&[
                DATABASE,
                SECRET,
                ("MAIL_TRANSPORT", "log"),
                ("MAIL_SMTP_URL", "smtp://user:secret@smtp.example.com:587"),
            ])
            .is_ok()
        );
    }

    /// The settings that a start warns of with `vars`, by name.
    fn named_as_sent_in_clear(vars: &[(&str, &str)]) -> Vec<String> {
        let mut all = vec![DATABASE, SECRET];
        all.extend_from_slice(vars);
        config(&all)
            .expect("accepted, to be warned of")
            .sent_in_clear()
            .into_iter()
            .map(|setting| setting.variable)
            .collect()
    }

    #[test]
    fn settings_that_would_put_a_secret_on_the_network_in_clear_are_named_once_each() {
        let named = named_as_sent_in_clear;

        // Both modules, orders and files, write and read there.
        assert_eq!(
            named(&[("CACHE_URL", "redis://:secret@cache.example.com:6379")]),
            ["CACHE_URL"]
        );
        assert_eq!(
            named(&[
                ("CACHE_URL", "rediss://cache.example.com"),
                ("CACHE_READ_URL", "valkey://user:secret@replica.example.com"),
            ]),
            ["CACHE_READ_URL"]
        );
        assert_eq!(
            named(&[("FILES_CACHE_URL", "redis://:secret@files-cache:6379")]),
            ["FILES_CACHE_URL"]
        );
        assert_eq!(
            named(&[("APP_WEB_URL", "http://app.example.com")]),
            ["APP_WEB_URL"]
        );
        // The client reads the scheme in any case.
        assert_eq!(
            named(&[
                ("APP_WEB_URL", "HTTP://app.example.com"),
                ("CACHE_URL", "REDIS://:secret@10.0.0.7"),
                ("ORDERS_CACHE_READ_URL", "valkey://:secret@orders-replica"),
            ]),
            ["APP_WEB_URL", "CACHE_URL", "ORDERS_CACHE_READ_URL"]
        );

        for vars in [
            &[("CACHE_URL", "rediss://:secret@cache.example.com:6380")][..],
            &[("CACHE_URL", "valkeys://user:secret@cache.example.com")],
            &[("CACHE_URL", "redis://cache:6379")],
            // A user name alone: no password is sent.
            &[("CACHE_URL", "redis://user@cache:6379")],
            &[("CACHE_URL", "redis://:secret@localhost:6379")],
            &[("CACHE_URL", "valkey://:secret@[::1]:6379")],
            &[("CACHE_URL", "unix:///run/redis.sock?pass=secret")],
            &[("CACHE_URL", "redis+unix:///run/redis.sock?pass=secret")],
            &[("CACHE_URL", "valkey+unix:///run/valkey.sock?pass=secret")],
            &[("APP_WEB_URL", "https://app.example.com")],
            &[("APP_WEB_URL", "http://127.0.0.1:3000")],
            &[("APP_WEB_URL", "http://localhost:3000")],
        ] {
            assert_eq!(named(vars), Vec::<String>::new(), "{vars:?}");
        }

        // What the server logs names the variable, never its value.
        let listed = config(&[
            DATABASE,
            SECRET,
            ("FILES_CACHE_URL", "redis://:secret@files-cache:6379"),
        ])
        .unwrap()
        .sent_in_clear();
        let [setting] = listed.as_slice() else {
            panic!("one setting, not {listed:?}");
        };
        let warning = setting.to_string();
        assert!(warning.starts_with("FILES_CACHE_URL is "), "{warning}");
        assert!(warning.contains("rediss://"), "{warning}");
        assert!(!warning.contains(":secret@"), "{warning}");
        assert!(!warning.contains("files-cache"), "{warning}");
    }

    #[test]
    fn a_central_cache_that_only_keeps_callers_windows_is_named_while_it_keeps_them() {
        // Each module has a cache of its own, reached over TLS.
        let own_caches = [
            ("CACHE_URL", "redis://:secret@cache.example.com:6379"),
            ("CACHE_READ_URL", "redis://:secret@replica.example.com:6379"),
            ("ORDERS_CACHE_URL", "rediss://:secret@orders-cache:6380"),
            ("FILES_CACHE_URL", "rediss://:secret@files-cache:6380"),
        ];
        let named =
            |vars: &[(&str, &str)]| named_as_sent_in_clear(&[&own_caches[..], vars].concat());
        let replica = ("DATABASE_READ_URL", "postgres://replica/app");

        assert_eq!(
            named(&[]),
            Vec::<String>::new(),
            "nothing connects to the central one"
        );
        assert_eq!(
            named(&[replica]),
            ["CACHE_URL"],
            "its writer keeps the windows, never its replica"
        );
        assert_eq!(
            named(&[("FILES_DATABASE_READ_URL", "postgres://files-replica/app")]),
            ["CACHE_URL"],
            "for one module's own replica too"
        );
        assert_eq!(
            named(&[replica, ("DATABASE_READ_YOUR_WRITES_SECS", "0")]),
            Vec::<String>::new(),
            "no windows are kept"
        );
    }

    #[test]
    fn otlp_headers_are_written_as_opentelemetry_reads_them() {
        for headers in [
            "api-key=abc123",
            "x-honeycomb-team=abc, x-honeycomb-dataset=bento",
            "Authorization=Basic%20dXNlcjpwYXNz",
            "Authorization=Api-Token%20dt0c01.ABC.DEF,",
            "dd-api-key=abc,dd-otlp-source=datadog",
            "x-sentry-auth=sentry%20sentry_key=abc",
        ] {
            assert_eq!(check_headers(headers), Ok(()), "{headers}");
        }
    }

    #[test]
    fn sentry_is_on_with_a_dsn() {
        let config = config(&[
            DATABASE,
            SECRET,
            ("SENTRY_DSN", "https://abc123@o1.ingest.sentry.io/42"),
            ("SENTRY_ENVIRONMENT", "staging"),
        ])
        .unwrap();

        let sentry = config.telemetry.sentry.unwrap();
        assert_eq!(sentry.dsn, "https://abc123@o1.ingest.sentry.io/42");
        assert_eq!(sentry.environment.as_deref(), Some("staging"));
        assert_eq!(sentry.release, None);

        let err =
            self::config(&[DATABASE, SECRET, ("SENTRY_DSN", "abc123-not-a-dsn")]).unwrap_err();
        assert!(
            matches!(
                err,
                ConfigError::InvalidSecret {
                    name: "SENTRY_DSN",
                    ..
                }
            ),
            "{err}"
        );
        assert!(!err.to_string().contains("abc123"), "{err}");

        let insecure = |dsn| self::config(&[DATABASE, SECRET, ("SENTRY_DSN", dsn)]);
        let err = insecure("http://abc123@sentry.example.com/42").unwrap_err();
        assert!(
            matches!(&err, ConfigError::InvalidSecret { name: "SENTRY_DSN", reason } if reason.contains("https")),
            "{err}"
        );
        assert!(!err.to_string().contains("abc123"), "{err}");
        assert!(
            insecure("http://abc123@localhost:9000/42").is_ok(),
            "on this machine"
        );
    }

    #[test]
    fn uploads_are_at_most_what_graphql_can_count() {
        let max_bytes =
            |value: &str| files(&[("FILES_MAX_BYTES", value)]).map(|files| files.max_bytes);

        assert_eq!(max_bytes("2147483647").unwrap(), 2_147_483_647);
        for too_large in ["2147483648", "18446744073709551615"] {
            let err = max_bytes(too_large).unwrap_err();
            assert!(
                matches!(&err, ConfigError::Invalid { name: "FILES_MAX_BYTES", reason, .. } if reason.contains("at most 2147483647")),
                "{err}"
            );
        }
    }

    #[test]
    fn cors_allows_the_origins_it_is_given_exactly() {
        let origins = |value: &str| {
            config(&[DATABASE, SECRET, ("APP_CORS_ALLOWED_ORIGINS", value)])
                .map(|config| config.http.cors_allowed_origins)
        };

        assert_eq!(
            origins(" https://app.example.com, http://localhost:3000 ,").unwrap(),
            ["https://app.example.com", "http://localhost:3000"]
        );
        assert!(origins(" ").unwrap().is_empty(), "blank is unset: off");
        for (value, says) in [
            ("*", "list each origin"),
            ("https://app.example.com, *", "list each origin"),
            // Browsers send neither a trailing slash, nor a default port,
            // nor capitals: such an entry would never match.
            (
                "https://app.example.com/",
                r#"write "https://app.example.com""#,
            ),
            (
                "https://app.example.com:443",
                r#"write "https://app.example.com""#,
            ),
            (
                "https://App.Example.com",
                r#"write "https://app.example.com""#,
            ),
            ("app.example.com", "is not an origin"),
            ("https://app.example.com/path", "is not an origin"),
            ("https://user@app.example.com", "is not an origin"),
            ("ftp://app.example.com", "is not an origin"),
            ("null", "is not an origin"),
        ] {
            let err = origins(value).unwrap_err();
            assert!(
                matches!(&err, ConfigError::Invalid { name: "APP_CORS_ALLOWED_ORIGINS", reason, .. } if reason.contains(says)),
                "{value}: {err}"
            );
        }
    }

    #[test]
    fn the_server_answers_for_the_hosts_it_is_given() {
        let hosts = |value: &str| {
            config(&[DATABASE, SECRET, ("APP_ALLOWED_HOSTS", value)])
                .map(|config| config.http.allowed_hosts)
        };

        let listed = hosts(" api.example.com, *.example.org ,[::1],").unwrap();
        assert_eq!(
            listed.iter().map(ToString::to_string).collect::<Vec<_>>(),
            ["api.example.com", "*.example.org", "[::1]"]
        );
        assert!(hosts(" ").unwrap().is_empty(), "blank is unset: any host");
        for (value, says) in [
            ("api.example.com, *", "leave it blank"),
            (
                "api.example.com,https://www.example.com",
                r#"write "www.example.com""#,
            ),
            // It would answer for every host, not for none.
            (" , ,", "it has commas and no host"),
        ] {
            let err = hosts(value).unwrap_err();
            assert!(
                matches!(&err, ConfigError::Invalid { name: "APP_ALLOWED_HOSTS", reason, .. } if reason.contains(says)),
                "{value}: {err}"
            );
        }
    }

    #[test]
    fn the_servers_own_address_is_an_origin_and_https_off_this_machine() {
        let public_url = |value: &str| {
            config(&[DATABASE, SECRET, ("APP_PUBLIC_URL", value)])
                .map(|config| config.http.public_url)
        };

        assert_eq!(config(&[DATABASE, SECRET]).unwrap().http.public_url, None);
        assert_eq!(public_url(" ").unwrap(), None, "blank is unset");
        for (value, read) in [
            (" https://api.example.com ", "https://api.example.com"),
            (
                "https://api.example.com:8443",
                "https://api.example.com:8443",
            ),
            ("http://localhost:8080", "http://localhost:8080"),
            ("http://127.0.0.1:8080", "http://127.0.0.1:8080"),
            ("http://[::1]:8080", "http://[::1]:8080"),
        ] {
            assert_eq!(public_url(value).unwrap().as_deref(), Some(read));
        }
        for (value, says) in [
            ("http://api.example.com", "must begin with https://"),
            ("http://localhost.example.com", "must begin with https://"),
            (
                "https://api.example.com/",
                r#"write "https://api.example.com""#,
            ),
            ("https://api.example.com/bento", "is not an origin"),
            ("https://ada@api.example.com", "is not an origin"),
            (
                "https://api.example.com,https://example.com",
                "is not an origin",
            ),
            ("api.example.com", "is not an origin"),
            ("*", "is not an origin"),
        ] {
            let err = public_url(value).unwrap_err();
            assert!(
                matches!(&err, ConfigError::Invalid { name: "APP_PUBLIC_URL", reason, .. } if reason.contains(says)),
                "{value}: {err}"
            );
        }
    }

    #[test]
    fn apps_are_named_only_with_the_servers_own_address_and_accounts() {
        const APPS: (&str, &str) = ("AUTH_CONNECTED_APPS", " claude.ai, chatgpt.com ,");
        const PUBLIC_URL: (&str, &str) = ("APP_PUBLIC_URL", "https://api.example.com");
        const PROVIDER: [(&str, &str); 3] = [
            ("AUTH_PROVIDER", "oidc"),
            ("AUTH_OIDC_ISSUER", "https://id.example.com"),
            ("AUTH_OIDC_AUDIENCE", "bento"),
        ];
        let named = |vars: &[(&str, &str)]| {
            let config = config(&[&[DATABASE, SECRET], vars].concat())?;
            let AuthConfig::Builtin(auth) = config.auth else {
                panic!("this server keeps the accounts");
            };
            Ok::<_, ConfigError>(auth.connected_apps)
        };

        assert!(named(&[]).unwrap().is_empty(), "none unless they are set");
        assert!(named(&[("AUTH_CONNECTED_APPS", " , ")]).unwrap().is_empty());
        assert_eq!(
            named(&[APPS, PUBLIC_URL]).unwrap(),
            ["claude.ai", "chatgpt.com"]
        );
        let err = named(&[APPS]).unwrap_err();
        assert!(
            matches!(err, ConfigError::ConnectedAppsWithoutPublicUrl),
            "{err}"
        );
        // Whatever else is set: no app could be let in, so it says so.
        let behind_provider = [&[DATABASE], &PROVIDER[..]].concat();
        for more in [&[APPS][..], &[APPS, PUBLIC_URL]] {
            let err = config_err(&[&behind_provider, more].concat());
            assert!(
                matches!(err, ConfigError::ConnectedAppsBehindProvider),
                "{err}"
            );
        }
        assert!(config(&[&behind_provider[..], &[PUBLIC_URL]].concat()).is_ok());
    }

    #[test]
    fn graphiql_and_introspection_are_off_unless_set_to_true() {
        let read = |graphiql: Option<&str>, introspection: Option<&str>| {
            let mut vars = vec![DATABASE, SECRET];
            vars.extend(graphiql.map(|value| ("APP_GRAPHIQL", value)));
            vars.extend(introspection.map(|value| ("APP_GRAPHQL_INTROSPECTION", value)));
            let config = config(&vars).expect("both are read");
            let checked = config.check_graphiql(true).map_err(|err| err.to_string());
            (
                config.http.graphiql,
                config.http.graphql_introspection,
                checked,
            )
        };

        assert_eq!(read(None, None), (false, false, Ok(())));
        assert_eq!(read(Some("false"), Some("false")), (false, false, Ok(())));
        assert_eq!(read(Some("true"), Some("true")), (true, true, Ok(())));
        // For clients that generate code from the schema.
        assert_eq!(read(None, Some("true")), (false, true, Ok(())));
        // Read, so that the commands that serve no GraphQL still run; only
        // `serve` checks.
        for introspection in [None, Some("false")] {
            let (graphiql, introspected, checked) = read(Some("true"), introspection);
            assert!(graphiql && !introspected);
            let refused = checked.expect_err("serve refuses GraphiQL without introspection");
            assert!(
                refused.contains("APP_GRAPHIQL") && refused.contains("APP_GRAPHQL_INTROSPECTION"),
                "{refused}"
            );
        }
    }

    #[test]
    fn graphiql_and_introspection_need_graphql() {
        let check = |set: &[(&str, &str)]| {
            let config = config(&[&[DATABASE, SECRET], set].concat()).expect("both are read");
            let checked = config.check_graphiql(false);
            checked.map_err(|err| err.to_string())
        };
        let refusal = |variable: &str| {
            Err(format!(
                "{variable} is true, but GraphQL is off: turn it on with APP_GRAPHQL=true, or \
                 `graphql = true` under [apis] in app.toml, or set {variable}=false"
            ))
        };

        assert_eq!(check(&[]), Ok(()));
        for introspection in ["true", "false"] {
            let set = [
                ("APP_GRAPHIQL", "true"),
                ("APP_GRAPHQL_INTROSPECTION", introspection),
            ];
            assert_eq!(check(&set), refusal("APP_GRAPHIQL"));
        }
        assert_eq!(
            check(&[("APP_GRAPHQL_INTROSPECTION", "true")]),
            refusal("APP_GRAPHQL_INTROSPECTION")
        );
    }

    #[test]
    fn the_openapi_document_is_off_unless_set_to_true() {
        let read = |openapi: Option<&str>| {
            let mut vars = vec![DATABASE, SECRET];
            vars.extend(openapi.map(|value| ("APP_OPENAPI", value)));
            config(&vars).expect("it is read").http.openapi
        };

        assert!(!read(None));
        assert!(!read(Some("false")));
        assert!(read(Some("true")));
        for value in ["yes", "1", "on", "TRUE", " true", ""] {
            let err = config_err(&[DATABASE, SECRET, ("APP_OPENAPI", value)]);
            assert!(
                matches!(&err, ConfigError::Invalid { name: "APP_OPENAPI", value: shown, .. } if shown == value),
                "APP_OPENAPI={value:?}: {err}"
            );
        }
    }

    #[test]
    fn the_seeds_password_has_no_default_and_is_read_as_it_is() {
        let read = |password: Option<&str>| {
            let mut vars = vec![DATABASE, SECRET];
            vars.extend(password.map(|value| ("SEED_PASSWORD", value)));
            config(&vars).expect("it is read").seed.password
        };

        assert_eq!(read(None), None);
        assert_eq!(
            read(Some("  ")),
            None,
            "blank, as a line of .env left empty"
        );
        // Spaces around a password are part of it.
        assert_eq!(read(Some(" a password ")).as_deref(), Some(" a password "));
    }

    #[test]
    fn graphiql_and_introspection_are_true_or_false_and_nothing_else() {
        for name in ["APP_GRAPHIQL", "APP_GRAPHQL_INTROSPECTION"] {
            for value in ["yes", "1", "on", "TRUE", " true", ""] {
                let err = config_err(&[DATABASE, SECRET, (name, value)]);
                assert!(
                    matches!(&err, ConfigError::Invalid { name: invalid, value: shown, .. } if *invalid == name && shown == value),
                    "{name}={value:?}: {err}"
                );
            }
        }
    }

    #[test]
    fn invalid_values_name_the_variable() {
        for (name, value) in [
            ("APP_PORT", "eighty"),
            ("AUTH_PROVIDER", "ldap"),
            ("MAIL_TRANSPORT", "pigeon"),
            ("JOBS_QUEUE", "carrier-pigeon"),
            ("APP_ENCRYPTION", "true"),
        ] {
            let err =
                config(&[("DATABASE_URL", "postgres://x"), SECRET, (name, value)]).unwrap_err();
            assert!(err.to_string().contains(name), "{err}");
        }
        for (name, value) in [("FILES_STORAGE", "floppy"), ("FILES_MAX_BYTES", "-1")] {
            let err = files(&[(name, value)]).unwrap_err();
            assert!(err.to_string().contains(name), "{err}");
        }
    }

    /// A process that does not run the files module asks for none of them.
    #[test]
    fn the_configuration_does_not_read_the_files_settings() {
        for wrong in [
            ("FILES_STORAGE", "s3"),
            ("FILES_STORAGE", "floppy"),
            ("FILES_MAX_BYTES", "-1"),
            ("FILES_MAX_UPLOADS", "0"),
        ] {
            assert!(files(&[wrong]).is_err());
            assert!(config(&[DATABASE, SECRET, wrong]).is_ok(), "{wrong:?}");
        }
    }

    #[test]
    fn a_root_key_put_into_the_setting_beside_its_own_is_not_shown() {
        let key = "hunter2-hunter2-hunter2-hunter2-hunter2";

        let refused = config(&[("DATABASE_URL", "postgres://x"), ("APP_ENCRYPTION", key)]);

        assert_eq!(
            refused.unwrap_err().to_string(),
            "invalid value for APP_ENCRYPTION (not shown, as it may hold a secret): expected \
             `on`, `both` or `off`"
        );
    }

    #[test]
    fn debug_output_redacts_secrets() {
        let config = config(&[
            ("DATABASE_URL", "postgres://user:hunter2@db/app"),
            ("DATABASE_READ_URL", "postgres://user:hunter2@replica/app"),
            ("FILES_DATABASE_URL", "postgres://user:hunter2@files/app"),
            ("CACHE_URL", "rediss://user:hunter2@cache:6379"),
            ("AUTH_JWT_SECRET", "hunter2-hunter2-hunter2-hunter2-hunter2"),
            (
                "AUTH_JWT_PREVIOUS_SECRETS",
                "hunter2-hunter2-hunter2-hunter2-hunter2-1,hunter2-hunter2-hunter2-hunter2-2",
            ),
            (
                "AUTH_ATTEMPTS_KEY",
                "hunter2-hunter2-hunter2-hunter2-hunter2-3",
            ),
            ("MAIL_SMTP_URL", "smtps://user:hunter2@mail.example.com"),
            ("SEED_PASSWORD", "hunter2 hunter2"),
            (
                "APP_ENCRYPTION_KEY",
                "hunter2-hunter2-hunter2-hunter2-hunter2-4",
            ),
            (
                "APP_ENCRYPTION_PREVIOUS_KEYS",
                "hunter2-hunter2-hunter2-hunter2-hunter2-5",
            ),
        ])
        .unwrap();
        let debug = format!("{config:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(debug.contains("FILES_DATABASE_URL (<redacted>)"), "{debug}");
        assert!(
            debug.contains(r#"SeedConfig { password: Some("<redacted>") }"#),
            "{debug}"
        );
        assert!(
            debug.contains("jwt_previous_secrets: [<redacted>; 2]"),
            "how many, never which: {debug}"
        );
        assert!(
            debug.contains(r#"attempts_key: Some("<redacted>")"#),
            "{debug}"
        );
        assert!(
            debug.contains(r#"key: Some("<redacted>"), previous_keys: [<redacted>; 1]"#),
            "{debug}"
        );
        let wired = crate::crypto::Encryption::new(&config.encryption).unwrap();
        assert!(!format!("{wired:?}").contains("hunter2"), "{wired:?}");

        let resend = self::config(&[
            DATABASE,
            SECRET,
            ("MAIL_TRANSPORT", "resend"),
            ("MAIL_API_KEY", "re_hunter2"),
            ("MAIL_API_URL", "https://url-user:url-secret@example.com"),
        ])
        .unwrap();
        let debug = format!("{resend:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(!debug.contains("url-user"), "{debug}");
        assert!(!debug.contains("url-secret"), "{debug}");
        assert!(debug.contains("Resend"), "{debug}");

        let sentry = self::config(&[
            DATABASE,
            SECRET,
            ("SENTRY_DSN", "https://hunter2@o1.ingest.sentry.io/42"),
        ])
        .unwrap();
        let debug = format!("{sentry:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(debug.contains("SentryConfig"), "{debug}");
    }
}
