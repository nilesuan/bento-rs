//! Configuration, read once at startup from environment variables.
//! `.env.example` lists every variable and its default.

use std::{
    collections::BTreeMap,
    fmt,
    net::{IpAddr, SocketAddr},
    path::PathBuf,
    str::FromStr,
    time::Duration,
};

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
    pub auth: AuthConfig,
    pub mail: MailConfig,
    pub files: FilesConfig,
}

#[derive(Debug, Clone)]
pub struct HttpConfig {
    pub host: IpAddr,
    pub port: u16,
    /// Requests running longer than this get a 503.
    pub request_timeout: Duration,
    /// The address of the web app. Links in emails point there, and the
    /// web app posts their tokens to the API.
    pub web_url: String,
    /// The header in which a trusted reverse proxy passes the client's
    /// address, such as `X-Forwarded-For`; the server reads the rightmost
    /// address, the one the proxy added. Unset, the client is the TCP peer,
    /// which is right only when nothing sits in front of the server.
    /// Policies test the result as `request:SourceIp`.
    pub client_ip_header: Option<String>,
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
    pub central: Endpoints,
    /// The size of each pool. There is one pool per distinct URL, so a
    /// module with its own database adds one, and a replica another.
    pub max_connections: u32,
    /// Apply pending migrations when the server starts.
    pub run_migrations: bool,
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

/// A server to write to, and one to read from that may lag behind it: a
/// replica. Without a replica, both are the writer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    pub writer: Endpoint,
    pub reader: Endpoint,
}

impl Endpoints {
    fn new(writer: Endpoint, reader: Option<Endpoint>) -> Self {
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
        own_writer: Option<Endpoint>,
        own_reader: Option<Endpoint>,
        central: Option<&Self>,
    ) -> Result<Option<Self>, Endpoint> {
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
    pub database: Endpoints,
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
    /// access token (refresh tokens keep working).
    pub jwt_secret: String,
    /// The `iss` claim of access tokens.
    pub jwt_issuer: String,
    pub access_token_ttl: Duration,
    /// How long a session lasts without being used.
    pub refresh_token_ttl: Duration,
}

/// Written by hand so the secret never reaches the logs.
impl fmt::Debug for BuiltinAuthConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BuiltinAuthConfig")
            .field("jwt_secret", &"<redacted>")
            .field("jwt_issuer", &self.jwt_issuer)
            .field("access_token_ttl", &self.access_token_ttl)
            .field("refresh_token_ttl", &self.refresh_token_ttl)
            .finish()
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
    /// `AUTH_OIDC_NAME_CLAIM`: `name`.
    pub name_claim: String,
    /// Where the provider's keys are (`AUTH_OIDC_JWKS_URL`), for one without
    /// a discovery document.
    pub jwks_url: Option<String>,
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
    /// Through an email provider's HTTP API: `mailgun`, `mailchimp`,
    /// `sendgrid`, `postmark` or `resend`.
    Api(MailApiConfig),
    /// Written to the log instead of sent, links included (`log`).
    /// Development only.
    Log,
}

/// Written by hand so the SMTP URL, which may hold a password, never
/// reaches the logs.
impl fmt::Debug for MailTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Smtp { .. } => f.debug_struct("Smtp").field("url", &"<redacted>").finish(),
            Self::Api(api) => f.debug_tuple("Api").field(api).finish(),
            Self::Log => f.write_str("Log"),
        }
    }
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
            "mailgun" => Ok(Self::Mailgun),
            "mailchimp" => Ok(Self::Mailchimp),
            "sendgrid" => Ok(Self::SendGrid),
            "postmark" => Ok(Self::Postmark),
            "resend" => Ok(Self::Resend),
            "log" => Ok(Self::Log),
            _ => Err(
                "expected `smtp`, `mailgun`, `mailchimp`, `sendgrid`, `postmark`, `resend` \
                 or `log`"
                    .to_owned(),
            ),
        }
    }
}

/// The files module: where uploads are kept, and how large they may be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesConfig {
    pub storage: FileStorage,
    /// The largest upload accepted, in bytes. An upload is held in memory
    /// while it is stored.
    pub max_bytes: usize,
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
    #[error("{reader} is set, but not {writer}: a cache's replica needs the cache it copies")]
    ReaderWithoutWriter { reader: String, writer: String },
    #[error("invalid value {value:?} for {name}: {reason}")]
    Invalid {
        name: &'static str,
        value: String,
        reason: String,
    },
    #[error(
        "AUTH_JWT_SECRET is the example from .env.example, which anyone can read: \
         it only serves on a loopback APP_HOST. Generate one with `openssl rand -base64 48`"
    )]
    PublicJwtSecret,
}

/// The `AUTH_JWT_SECRET` of `.env.example`. It is published, so anyone
/// could sign tokens with it: it is refused unless the server listens on
/// this machine alone.
pub const EXAMPLE_JWT_SECRET: &str = "local-development-only-change-me-0123456789";

impl Config {
    /// Reads the configuration from the process environment, with the
    /// database and cache of each of `modules`, which are module names
    /// such as `files`.
    pub fn from_env(modules: &[&str]) -> Result<Self, ConfigError> {
        Self::from_lookup(modules, |name| std::env::var(name).ok())
    }

    /// Reads the configuration through `lookup`, which returns the value of
    /// a variable if it is set. Lets tests avoid touching the real environment.
    pub fn from_lookup(
        modules: &[&str],
        lookup: impl Fn(&str) -> Option<String>,
    ) -> Result<Self, ConfigError> {
        let env = Env(lookup);
        let database = Endpoints::new(
            Endpoint::new("DATABASE_URL", env.required("DATABASE_URL")?),
            env.endpoint("DATABASE_READ_URL"),
        );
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
                web_url: env.parse_or("APP_WEB_URL", "http://localhost:3000")?,
                client_ip_header: env.optional("APP_CLIENT_IP_HEADER"),
            },
            database: DatabaseConfig {
                central: database,
                max_connections: env.parse_or("DATABASE_MAX_CONNECTIONS", "10")?,
                run_migrations: env.parse_or("DATABASE_RUN_MIGRATIONS", "true")?,
            },
            cache,
            modules,
            log: LogConfig {
                filter: env.parse_or("RUST_LOG", DEFAULT_LOG_FILTER)?,
                format: env.parse_or("LOG_FORMAT", "pretty")?,
            },
            auth: match env.parse_or("AUTH_PROVIDER", "builtin")? {
                AuthProvider::Builtin => AuthConfig::Builtin(BuiltinAuthConfig {
                    jwt_secret: env.required("AUTH_JWT_SECRET")?,
                    jwt_issuer: env.parse_or("AUTH_JWT_ISSUER", "bento")?,
                    access_token_ttl: Duration::from_secs(
                        env.parse_or("AUTH_ACCESS_TOKEN_TTL_SECS", "900")?,
                    ),
                    refresh_token_ttl: Duration::from_secs(
                        env.parse_or("AUTH_REFRESH_TOKEN_TTL_SECS", "2592000")?,
                    ),
                }),
                AuthProvider::Oidc => AuthConfig::Oidc(OidcConfig {
                    issuer: env.non_blank("AUTH_OIDC_ISSUER")?,
                    audience: env.non_blank("AUTH_OIDC_AUDIENCE")?,
                    audience_claim: env.optional_or("AUTH_OIDC_AUDIENCE_CLAIM", "aud"),
                    subject_claim: env.optional_or("AUTH_OIDC_SUBJECT_CLAIM", "sub"),
                    email_claim: env.optional_or("AUTH_OIDC_EMAIL_CLAIM", "email"),
                    email_verified_claim: env
                        .optional_or("AUTH_OIDC_EMAIL_VERIFIED_CLAIM", "email_verified"),
                    name_claim: env.optional_or("AUTH_OIDC_NAME_CLAIM", "name"),
                    jwks_url: env.optional("AUTH_OIDC_JWKS_URL"),
                }),
            },
            mail: MailConfig {
                transport: match env.parse_or("MAIL_TRANSPORT", "smtp")? {
                    TransportKind::Smtp => MailTransport::Smtp {
                        url: env.parse_or("MAIL_SMTP_URL", "smtp://localhost:1025")?,
                    },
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
            },
            files: FilesConfig {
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
                // 10 MiB.
                max_bytes: env.parse_or("FILES_MAX_BYTES", "10485760")?,
            },
        };
        if let AuthConfig::Builtin(auth) = &config.auth
            && auth.jwt_secret == EXAMPLE_JWT_SECRET
            && !config.http.host.is_loopback()
        {
            return Err(ConfigError::PublicJwtSecret);
        }
        Ok(config)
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

    /// `module`'s database and cache: its own, or else the central ones.
    fn module(
        &self,
        module: &str,
        database: &Endpoints,
        cache: Option<&Endpoints>,
    ) -> Result<ModuleConfig, ConfigError> {
        let prefix = module.to_ascii_uppercase();
        let own = |name: &str| self.endpoint(&format!("{prefix}_{name}"));
        // With the central database to fall back on, there always is one.
        let database = Endpoints::resolve(
            own("DATABASE_URL"),
            own("DATABASE_READ_URL"),
            Some(database),
        )
        .ok()
        .flatten()
        .unwrap_or_else(|| database.clone());
        let cache = Endpoints::resolve(own("CACHE_URL"), own("CACHE_READ_URL"), cache).map_err(
            |reader| ConfigError::ReaderWithoutWriter {
                reader: reader.variable,
                writer: format!("{prefix}_CACHE_URL or CACHE_URL"),
            },
        )?;
        Ok(ModuleConfig { database, cache })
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn config(vars: &[(&str, &str)]) -> Result<Config, ConfigError> {
        let vars: HashMap<String, String> = vars
            .iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect();
        Config::from_lookup(&["orders", "files"], |name| vars.get(name).cloned())
    }

    const SECRET: (&str, &str) = ("AUTH_JWT_SECRET", "a-secret-of-at-least-thirty-two-bytes");
    const DATABASE: (&str, &str) = ("DATABASE_URL", "postgres://central/app");

    fn endpoint(variable: &str, url: &str) -> Endpoint {
        Endpoint::new(variable, url.to_owned())
    }

    fn endpoints(writer: Endpoint, reader: Endpoint) -> Endpoints {
        Endpoints { writer, reader }
    }

    fn module<'a>(config: &'a Config, name: &str) -> &'a ModuleConfig {
        &config.modules[name]
    }

    #[test]
    fn the_published_example_secret_serves_this_machine_alone() {
        let on = |host| {
            config(&[
                ("DATABASE_URL", "postgres://localhost/bento"),
                ("AUTH_JWT_SECRET", EXAMPLE_JWT_SECRET),
                ("APP_HOST", host),
            ])
        };

        assert!(on("127.0.0.1").is_ok());
        assert!(on("::1").is_ok());
        assert!(matches!(on("0.0.0.0"), Err(ConfigError::PublicJwtSecret)));
        assert!(
            include_str!("../../../.env.example")
                .contains(&format!("\nAUTH_JWT_SECRET={EXAMPLE_JWT_SECRET}\n")),
            "EXAMPLE_JWT_SECRET is the one in .env.example"
        );
    }

    #[test]
    fn only_the_database_url_and_the_jwt_secret_are_required() {
        let config = config(&[("DATABASE_URL", "postgres://localhost/app"), SECRET]).unwrap();

        assert_eq!(config.http.addr().to_string(), "127.0.0.1:8080");
        assert_eq!(config.http.request_timeout, Duration::from_secs(30));
        assert_eq!(config.http.web_url, "http://localhost:3000");
        assert_eq!(config.http.client_ip_header, None);
        assert_eq!(config.database.max_connections, 10);
        assert!(config.database.run_migrations);
        assert_eq!(config.cache, None);
        assert_eq!(config.log.format, LogFormat::Pretty);
        let AuthConfig::Builtin(auth) = &config.auth else {
            panic!("this server keeps the accounts by default");
        };
        assert_eq!(auth.jwt_issuer, "bento");
        assert_eq!(auth.access_token_ttl, Duration::from_secs(15 * 60));
        assert_eq!(auth.refresh_token_ttl, Duration::from_secs(30 * 24 * 3600));
        assert_eq!(
            config.mail.transport,
            MailTransport::Smtp {
                url: "smtp://localhost:1025".to_owned()
            }
        );
        assert_eq!(config.mail.from, "no-reply@example.com");
        assert_eq!(
            config.files,
            FilesConfig {
                storage: FileStorage::Local {
                    dir: PathBuf::from("data/files")
                },
                max_bytes: 10 * 1024 * 1024,
            }
        );
    }

    #[test]
    fn every_module_uses_the_central_database_and_no_cache_by_default() {
        let config = config(&[DATABASE, SECRET]).unwrap();

        let central = endpoint("DATABASE_URL", "postgres://central/app");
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
                endpoint("DATABASE_URL", "postgres://central/app"),
                endpoint("DATABASE_READ_URL", "postgres://replica/app"),
            )
        );
        // The central replica copies the central database, not this one.
        let files = endpoint("FILES_DATABASE_URL", "postgres://files/app");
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
                endpoint("DATABASE_URL", "postgres://central/app"),
                endpoint("ORDERS_DATABASE_READ_URL", "postgres://orders-replica/app"),
            )
        );
        assert_eq!(
            module(&config, "files").database,
            endpoints(
                endpoint("FILES_DATABASE_URL", "postgres://files/app"),
                endpoint("FILES_DATABASE_READ_URL", "postgres://files-replica/app"),
            )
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
        let s3 = [
            ("DATABASE_URL", "postgres://x"),
            SECRET,
            ("FILES_STORAGE", "s3"),
        ];
        assert!(matches!(
            config(&s3),
            Err(ConfigError::Missing("FILES_S3_BUCKET"))
        ));

        let config = config(&[
            s3[0],
            s3[1],
            s3[2],
            ("FILES_S3_BUCKET", "uploads"),
            ("FILES_S3_ENDPOINT", "http://localhost:9090"),
        ])
        .unwrap();
        assert_eq!(
            config.files.storage,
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
        assert!(matches!(
            config(&[("DATABASE_URL", "postgres://x")]),
            Err(ConfigError::Missing("AUTH_JWT_SECRET"))
        ));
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
                name_claim: "name".to_owned(),
                jwks_url: None,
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
        assert_eq!(oidc.name_claim, "nickname");
        assert_eq!(oidc.jwks_url.as_deref(), Some("https://keys.example/jwks"));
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

    #[test]
    fn invalid_values_name_the_variable() {
        for (name, value) in [
            ("APP_PORT", "eighty"),
            ("AUTH_PROVIDER", "ldap"),
            ("MAIL_TRANSPORT", "pigeon"),
            ("FILES_STORAGE", "floppy"),
            ("FILES_MAX_BYTES", "-1"),
        ] {
            let err =
                config(&[("DATABASE_URL", "postgres://x"), SECRET, (name, value)]).unwrap_err();
            assert!(err.to_string().contains(name), "{err}");
        }
    }

    #[test]
    fn debug_output_redacts_secrets() {
        let config = config(&[
            ("DATABASE_URL", "postgres://user:hunter2@db/app"),
            ("DATABASE_READ_URL", "postgres://user:hunter2@replica/app"),
            ("FILES_DATABASE_URL", "postgres://user:hunter2@files/app"),
            ("CACHE_URL", "rediss://user:hunter2@cache:6379"),
            ("AUTH_JWT_SECRET", "hunter2-hunter2-hunter2-hunter2-hunter2"),
            ("MAIL_SMTP_URL", "smtps://user:hunter2@mail.example.com"),
        ])
        .unwrap();
        let debug = format!("{config:?}");
        assert!(!debug.contains("hunter2"), "{debug}");
        assert!(debug.contains("FILES_DATABASE_URL (<redacted>)"), "{debug}");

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
    }
}
