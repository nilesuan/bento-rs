use std::{
    collections::{BTreeMap, BTreeSet},
    num::NonZeroU32,
    sync::Arc,
    time::Duration,
};

use access_application::{
    AccessGrantsService, AccessPorts, AccessUseCases, ClearGrants, PolicyAuthorizer,
};
use access_domain::{
    Admins, ChangeLog as AccessChangeLog, GrantRepository, GroupRepository, PolicyRepository,
    PolicySource, RoleRepository, Shipped, StoredGrants,
};
use access_infrastructure::{InMemoryAccessStore, PgAccessStore};
use anyhow::{Context, ensure};
use audit_application::{AuditUseCases, ChangeSources};
use features_application::FeaturesUseCases;
use features_domain::{ChangeLog as FeatureChangeLog, FeatureStore};
use features_infrastructure::{InMemoryFeatureStore, PgFeatureStore};
use files_application::FilesUseCases;
use files_domain::{BlobStore, ChangeLog as FileChangeLog, FileRepository};
use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository, PgFileRepository};
use identity_application::{
    AppSettings, AppSignInSettings, AttemptLimits, EraseUserIdentity, IdentityPorts,
    IdentityStores, IdentityUseCases, MAX_ACCESS_TOKEN_TTL, MAX_REFRESH_TOKEN_TTL, ProviderPorts,
    ProviderSettings, SendPasswordReset, ServiceAccountDirectoryService, SessionSettings,
    SessionsAndLinksService, TokenRevocationService,
};
use identity_domain::{
    AllowedApps, AppDocuments, AttemptKeys, AttemptLimiter, ChangeLog as IdentityChangeLog,
    ClientSecretRepository, ConnectedAppRepository, CredentialRepository,
    ExternalIdentityRepository, IdentityMailer, KnownWords, OneTimeTokenRepository, PasswordHasher,
    RefreshTokenRepository, RequiredClaim, Resources as TokenResources, RevokedTokens,
    ServiceAccountRepository,
};
use identity_infrastructure::{
    Argon2PasswordHasher, EmailIdentityMailer, HttpAppDocuments, InMemoryAppDocuments,
    InMemoryAttemptLimiter, InMemoryConnectedAppRepository, InMemoryCredentialRepository,
    InMemoryExternalIdentityRepository, InMemoryOneTimeTokenRepository,
    InMemoryRefreshTokenRepository, InMemoryRevokedTokens, InMemoryServiceAccountStore,
    JwtAccessTokens, OidcSettings, OidcTokens, PgConnectedAppRepository, PgCredentialRepository,
    PgExternalIdentityRepository, PgOneTimeTokenRepository, PgRefreshTokenRepository,
    PgRevokedTokens, PgServiceAccountStore, RedisRevokedTokens,
};
use jobs_application::{JobsUseCases, ReceiveWebhook};
use jobs_domain::{ChangeLog as JobChangeLog, DeadJobRepository, JobQueue, Schedules, UniqueKeys};
use jobs_infrastructure::{
    InMemoryDeadJobRepository, InMemoryJobQueue, InMemorySchedules, InMemoryUniqueKeys,
    PgDeadJobRepository, PgSchedules, PgUniqueKeys,
};
use kernel::{Clock, FeatureFlags, Jobs, Schedule, SystemClock, TimeDelta};
use notifications_application::{NotificationsUseCases, NotifierService};
use notifications_contracts::Notifier;
use notifications_domain::{EmailSender, NotificationRepository};
use notifications_infrastructure::{
    InMemoryMailbox, InMemoryNotificationRepository, PgNotificationRepository,
};
use platform::{
    cache::{Cache, MemoryCache, PerTenant, RedisCache, Unchecked},
    config::{AttemptLimitsConfig, AuthConfig, Config},
    crypto::{Encryption, ModuleKeys},
    database::Database,
    environment::Environment,
    resources::Resources,
    telemetry::Service,
};
use users_application::{
    OwnSteps, UserDirectoryService, UserErasers, UserRegistryService, UsersUseCases,
};
use users_contracts::{UserDirectory, UserRegistry};
use users_domain::{ChangeLog as UserChangeLog, Erasures as UserErasures, UserRepository};
use users_infrastructure::{InMemoryUserRepository, PgUserRepository};
use uuid::Uuid;

use crate::{
    MailerHost, Program,
    attempts::{CountedAttempts, attempt_limiter, attempt_limits, attempts_key},
    authorizer::CountedAuthorizer,
    bridges::{
        access::UsersAndServiceAccounts,
        identity::{AccessPrincipalGrants, NotificationsEmailOutbox, UsersAccounts},
        users::{IdentityServiceAccounts, IdentityUserSessions},
    },
    commands::choose_crypto_provider,
    features::CountedFlags,
    graphql,
    invoked_as::invoked_as,
    jobs::{Handlers, TracedJobs},
    keys::{self, report_previous_root_keys},
    module::{Host, Manifest, Plugged},
    program::Outermost,
    switches::{FeaturesOff, Off, OffModules, not_built},
    webhooks::CountedWebhooks,
};

/// A step of the erasure, stopped once it has run for `budget`: one that
/// stalls fails, as one that does not answer does, and the job takes the
/// next step. Here, since the users module's inner layers have no timer.
struct TimedEraser {
    inner: Arc<dyn kernel::UserEraser>,
    budget: std::time::Duration,
}

#[async_trait::async_trait]
impl kernel::UserEraser for TimedEraser {
    async fn erase_user(&self, user: &kernel::ErasedUser) -> Result<(), kernel::AppError> {
        tokio::time::timeout(self.budget, self.inner.erase_user(user))
            .await
            .map_err(kernel::AppError::internal)?
    }
}

/// Bounds each step of the erasure, so that one that stalls holds up no
/// other: it fails, and the next try takes it again. The modules' erasers
/// share half of `a_try` equally; ending the user's sessions and deleting
/// the account, the users module's own steps, which come first, get as long
/// as each of them, from the other half, which is also for queuing the last
/// pass.
fn bounded_erasure(
    own: OwnSteps,
    erasers: UserErasers,
    a_try: std::time::Duration,
) -> anyhow::Result<(OwnSteps, UserErasers)> {
    let slots = u32::try_from(erasers.len())?.max(1);
    let budget = a_try / 2 / slots;
    let timed = |inner| Arc::new(TimedEraser { inner, budget }) as Arc<dyn kernel::UserEraser>;
    let erasers = erasers
        .into_iter()
        .map(|(name, inner)| (name, timed(inner)))
        .collect();
    let own = OwnSteps {
        sessions: timed(own.sessions),
        account: timed(own.account),
    };
    Ok((own, erasers))
}

/// The framework's own modules, wired to concrete adapters, and what the
/// project's gave.
///
/// Adding a module to the framework: declare it in [`own_manifests`], build
/// its use cases in `Program::wire`, add a field here, then mount its routes
/// in `openapi.rs` and its fields in `graphql.rs`. A project's module needs
/// none of that: see [`Module`](crate::Module).
#[derive(Clone)]
pub struct Modules {
    pub users: UsersUseCases,
    /// `None` while the module is off, whether or not it ran before.
    pub files: Option<FilesUseCases>,
    pub features: FeaturesUseCases,
    pub notifications: NotificationsUseCases,
    pub access: AccessUseCases,
    pub identity: IdentityUseCases,
    pub jobs: JobsUseCases,
    /// Takes what other systems send to the webhooks of the modules that are
    /// on.
    pub receive_webhook: ReceiveWebhook,
    pub audit: AuditUseCases,
    /// The handler of each kind of job, for the worker.
    pub job_handlers: Handlers,
    /// What the modules queue their jobs through: a process that ends waits
    /// for those still being queued.
    pub queue: TracedJobs,
    /// What runs on a schedule, of the modules that are on.
    pub(crate) schedules: Vec<Schedule>,
    /// The users module's contract, for the `grant-role` command.
    pub user_directory: Arc<dyn UserDirectory>,
    /// The key of each module that encrypts or signs something, for the
    /// worker that goes over their rows. None where the modules are in
    /// memory.
    pub(crate) keys: Vec<ModuleKeys>,
    /// What the project's modules gave.
    pub(crate) plugged: Plugged,
    /// What the project calls its program.
    pub(crate) service: Service,
    /// What the project adds around the finished router.
    pub(crate) outermost: Option<Arc<Outermost>>,
}

/// What each of the framework's own modules declares, in the order that
/// their migrations run. A module's name is its schema, and what its own
/// settings start with: `FILES_DATABASE_URL`, `FILES_CACHE_URL`. The audit
/// module keeps nothing, so it has neither.
///
/// What not every project uses is off until it is turned on (ADR 0170).
pub(crate) fn own_manifests() -> Vec<Manifest> {
    vec![
        Manifest::new("users")
            .always_on()
            .access(users_domain::authorization::MODULE_ACCESS)
            .jobs(users_domain::jobs::JOBS)
            .migrations(&users_infrastructure::MIGRATOR)
            .tables(users_infrastructure::TABLES)
            .encrypted(users_infrastructure::ENCRYPTED),
        Manifest::new(FILES)
            .off_until_turned_on()
            .access(files_domain::authorization::MODULE_ACCESS)
            .features(files_domain::features::FEATURES)
            .jobs(files_domain::jobs::JOBS)
            .migrations(&files_infrastructure::MIGRATOR)
            .tables(files_infrastructure::TABLES)
            .encrypted(files_infrastructure::ENCRYPTED),
        Manifest::new("features")
            .always_on()
            .access(features_domain::authorization::MODULE_ACCESS)
            .migrations(&features_infrastructure::MIGRATOR)
            .tables(features_infrastructure::TABLES),
        Manifest::new("notifications")
            .always_on()
            .jobs(notifications_domain::jobs::JOBS)
            .migrations(&notifications_infrastructure::MIGRATOR)
            .tables(notifications_infrastructure::TABLES)
            .encrypted(notifications_infrastructure::ENCRYPTED),
        Manifest::new("access")
            .always_on()
            .access(access_domain::authorization::MODULE_ACCESS)
            .migrations(&access_infrastructure::MIGRATOR)
            .tables(access_infrastructure::TABLES)
            .signed(access_infrastructure::SIGNED),
        Manifest::new("identity")
            .always_on()
            .access(identity_domain::authorization::MODULE_ACCESS)
            .features(identity_domain::features::FEATURES)
            .jobs(identity_domain::jobs::JOBS)
            .migrations(&identity_infrastructure::MIGRATOR)
            .encrypted(identity_infrastructure::ENCRYPTED)
            .signed(identity_infrastructure::SIGNED),
        Manifest::new("jobs")
            .always_on()
            .access(jobs_domain::authorization::MODULE_ACCESS)
            .migrations(&jobs_infrastructure::MIGRATOR)
            .tables(jobs_infrastructure::TABLES)
            .encrypted(jobs_infrastructure::ENCRYPTED),
        Manifest::new("audit")
            .always_on()
            .access(audit_domain::authorization::MODULE_ACCESS),
    ]
}

/// The name of the files module, the only one of the framework's own that
/// has a switch.
pub(crate) const FILES: &str = "files";

/// What the modules take from the configuration, and from the command
/// that runs them. Not `Debug`: it may hold the JWT secret, and the root
/// key.
#[derive(Clone)]
pub struct Settings {
    /// Who keeps the accounts.
    pub authentication: Authentication,
    /// The web app that links in emails point to.
    pub web_url: String,
    /// The longest a request may run (`APP_REQUEST_TIMEOUT_SECS`): the
    /// erasure of a deleted user's data runs again once the requests that
    /// were running have ended (ADR 0042).
    pub request_timeout: Duration,
    /// Whether the process answers requests, and so checks tokens, as
    /// `serve` does: it then reaches an identity provider as it
    /// starts, and does not start while it cannot. One that checks none,
    /// such as `work` or `grant-role`, starts without reaching
    /// the provider, which it would reach only if it ever checked a token.
    pub checks_tokens: bool,
    /// How long an email is kept once it was sent or given up on.
    pub email_retention: TimeDelta,
    /// How many emails the process sends at once, at most
    /// ([`emails_at_once`]).
    pub emails_at_once: NonZeroU32,
    /// How long a dead job waits for an admin before it is forgotten,
    /// unless its kind is never swept.
    pub dead_job_retention: TimeDelta,
    /// Whether the modules encrypt the columns that they list, and the root
    /// keys that lock their keys.
    pub encryption: Encryption,
    /// The ids of the users and service accounts that may be admins
    /// (`ACCESS_ADMINS`, ADR 0183). None lets whoever holds the role be one.
    pub admins: Option<BTreeSet<Uuid>>,
    /// Where the project's own modules, and what it answers in the
    /// framework's place, read their settings.
    pub environment: Environment,
    /// The modules that are off (ADR 0170). None are, unless it says so.
    pub off: OffModules,
}

/// Who keeps the accounts, and signs the tokens that callers send
/// (`AUTH_PROVIDER`).
#[derive(Clone)]
pub enum Authentication {
    /// This server: people sign up and in with a password, and it signs
    /// their access tokens.
    Builtin {
        sessions: SessionSettings,
        /// How often the account flows and the token endpoint may be
        /// tried (`AUTH_LIMIT_*`).
        attempts: Box<AttemptLimits>,
        /// Signs access tokens, and reads them. At least 32 bytes.
        jwt_secret: String,
        /// The secrets that `jwt_secret` replaced: they sign no more, and
        /// still read the tokens they signed, until those expire. Each at
        /// least 32 bytes, and none of them `jwt_secret` (ADR 0085).
        jwt_previous_secrets: Vec<String>,
        jwt_issuer: String,
        /// Which apps may ask people to let them into their accounts, and
        /// the parts of the API that a token can be for alone (ADR 0165).
        apps: AppSettings,
    },
    /// An identity provider, whose tokens are checked over OpenID Connect.
    Provider {
        /// Which provider, and which claims of its tokens to read.
        tokens: OidcSettings,
        /// What its tokens are trusted to say.
        sign_in: ProviderSettings,
    },
}

/// `AUTH_ACCESS_TOKEN_TTL_SECS`, at most [`MAX_ACCESS_TOKEN_TTL`]: a token
/// that lived longer would outlast its revocation (ADR 0026).
fn access_token_ttl(duration: std::time::Duration) -> anyhow::Result<TimeDelta> {
    let ttl = TimeDelta::from_std(duration)
        .ok()
        .filter(|ttl| *ttl <= MAX_ACCESS_TOKEN_TTL);
    ttl.with_context(|| {
        format!(
            "AUTH_ACCESS_TOKEN_TTL_SECS may be at most {}: a revoked access token is refused \
             for that long, and no longer",
            MAX_ACCESS_TOKEN_TTL.num_seconds()
        )
    })
}

/// Which apps may ask people to let them in: those on `hosts`
/// (`AUTH_CONNECTED_APPS`), which are told that this server is at
/// `public_url` (`APP_PUBLIC_URL`). With no host named, none may.
///
/// No part of the API takes a token of its own yet, so an app has nothing
/// to ask for: what adds one names it here, by its address.
fn app_settings(hosts: &[String], public_url: Option<&str>) -> anyhow::Result<AppSettings> {
    let resources = TokenResources::default();
    if hosts.is_empty() {
        return Ok(AppSettings {
            resources,
            sign_in: None,
        });
    }
    let hosts: Vec<_> = hosts.iter().map(String::as_str).collect();
    let allowed = AllowedApps::parse(&hosts).context("invalid AUTH_CONNECTED_APPS")?;
    let issuer = public_url
        .context("AUTH_CONNECTED_APPS needs APP_PUBLIC_URL, the address of this server")?
        .to_owned();
    Ok(AppSettings {
        resources,
        sign_in: Some(AppSignInSettings { issuer, allowed }),
    })
}

/// `AUTH_REFRESH_TOKEN_TTL_SECS`, at most [`MAX_REFRESH_TOKEN_TTL`], so
/// that the expiry of a new session's token is always a date.
fn refresh_token_ttl(duration: std::time::Duration) -> anyhow::Result<TimeDelta> {
    let ttl = TimeDelta::from_std(duration)
        .ok()
        .filter(|ttl| *ttl <= MAX_REFRESH_TOKEN_TTL);
    ttl.with_context(|| {
        format!(
            "AUTH_REFRESH_TOKEN_TTL_SECS may be at most {} (ten years)",
            MAX_REFRESH_TOKEN_TTL.num_seconds()
        )
    })
}

/// A retention period from the configuration, which keeps each to ten
/// years at most (`platform::config::MAX_RETENTION_DAYS`).
fn retention(period: std::time::Duration) -> TimeDelta {
    TimeDelta::from_std(period).expect("platform::config keeps retention periods to ten years")
}

/// How many emails a process sends at once: a quarter of the
/// `max_connections` of the pool that they hold and of the `jobs` that its
/// worker runs at once, whichever is fewer, and one at least. Without a
/// limit, a slow mail server would hold up everything else:
/// - each send holds a connection of the notifications module's writer
///   until the mail server has answered
///   (`NotificationRepository::hold_claimed`), which requests and other jobs
///   would wait for;
/// - each takes one of the worker's slots ([`Handlers::add_at_most`]), and
///   other jobs would wait for theirs.
fn emails_at_once(max_connections: NonZeroU32, jobs: NonZeroU32) -> NonZeroU32 {
    NonZeroU32::new(max_connections.min(jobs).get() / 4).unwrap_or(NonZeroU32::MIN)
}

impl Settings {
    pub fn from_config(config: &Config) -> anyhow::Result<Self> {
        let authentication = match &config.auth {
            AuthConfig::Builtin(auth) => {
                let jwt_secret = auth.jwt_secret.clone().context(
                    "missing required environment variable AUTH_JWT_SECRET: every command but \
                     `migrate`, `migrations` and `routes` signs or checks access tokens",
                )?;
                let counted_by = attempts_key(auth.attempts_key.as_deref(), &jwt_secret)?;
                Authentication::Builtin {
                    sessions: SessionSettings {
                        access_token_ttl: access_token_ttl(auth.access_token_ttl)?,
                        refresh_token_ttl: refresh_token_ttl(auth.refresh_token_ttl)?,
                        token_retention: retention(auth.token_retention),
                    },
                    attempts: Box::new(attempt_limits(&auth.limits, counted_by)?),
                    jwt_previous_secrets: auth.jwt_previous_secrets.clone(),
                    jwt_secret,
                    jwt_issuer: auth.jwt_issuer.clone(),
                    apps: app_settings(&auth.connected_apps, config.http.public_url.as_deref())?,
                }
            }
            AuthConfig::Oidc(oidc) => Authentication::Provider {
                tokens: OidcSettings {
                    issuer: oidc.issuer.clone(),
                    audience: oidc.audience.clone(),
                    audience_claim: oidc.audience_claim.clone(),
                    subject_claim: oidc.subject_claim.clone(),
                    email_claim: oidc.email_claim.clone(),
                    email_verified_claim: oidc.email_verified_claim.clone(),
                    name_claim: oidc.name_claim.clone(),
                    jwks_url: oidc.jwks_url.clone(),
                    required_claim: oidc.required_claim.as_ref().map(|required| RequiredClaim {
                        claim: required.claim.clone(),
                        value: required.value.clone(),
                    }),
                },
                sign_in: ProviderSettings {
                    email_always_verified: oidc.email_always_verified,
                },
            },
        };
        let outbox = config
            .modules
            .get("notifications")
            .map_or(&config.database.central, |module| &module.database);
        Ok(Self {
            authentication,
            web_url: config.http.web_url.clone(),
            request_timeout: config.http.request_timeout,
            checks_tokens: true,
            email_retention: retention(config.mail.retention),
            emails_at_once: emails_at_once(
                outbox.writer.max_connections,
                config.workers.job_concurrency,
            ),
            dead_job_retention: retention(config.jobs.dead_retention),
            encryption: Encryption::new(&config.encryption)?,
            admins: config.admins.clone(),
            environment: Environment::process(),
            off: OffModules::default(),
        })
    }

    /// For tests and demos: this server keeps the accounts, and signs
    /// tokens with a secret that is public, with the default limits on
    /// attempts, and lets no app in. What it encrypts, only this process
    /// can open. Every module is on, and the project's find no setting of
    /// theirs set. Never use it to serve real users.
    pub fn for_tests() -> Self {
        let jwt_secret = "a public secret, for tests and demos only";
        Self {
            authentication: Authentication::Builtin {
                sessions: SessionSettings::default(),
                attempts: Box::new(
                    attempt_limits(&AttemptLimitsConfig::default(), jwt_secret)
                        .expect("the default limits are valid"),
                ),
                jwt_secret: jwt_secret.to_owned(),
                jwt_previous_secrets: Vec::new(),
                jwt_issuer: "tests".to_owned(),
                apps: AppSettings::default(),
            },
            web_url: "http://localhost:3000".to_owned(),
            request_timeout: Duration::from_secs(30),
            checks_tokens: true,
            email_retention: TimeDelta::days(30),
            // No fewer than a test's worker runs at once: an email put off
            // would wait for a clock that only the test moves.
            emails_at_once: NonZeroU32::new(16).expect("not zero"),
            dead_job_retention: TimeDelta::days(90),
            encryption: Encryption::for_tests(),
            admins: None,
            environment: Environment::default(),
            off: OffModules::default(),
        }
    }

    /// The keys that the limits on attempts count by, derived from
    /// `AUTH_ATTEMPTS_KEY` or `AUTH_JWT_SECRET` ([`attempts_key`]), which
    /// every instance shares, or `None` when an identity provider keeps the
    /// accounts, and this server has no such secret. The limits on requests
    /// count by them too (ADR 0084).
    pub fn attempt_keys(&self) -> Option<&AttemptKeys> {
        match &self.authentication {
            Authentication::Builtin { attempts, .. } => Some(&attempts.keys),
            Authentication::Provider { .. } => None,
        }
    }

    /// The same settings, with the limits on attempts that `limits` sets.
    /// Does nothing when an identity provider keeps the accounts.
    pub fn with_attempt_limits(mut self, limits: impl FnOnce(&mut AttemptLimits)) -> Self {
        if let Authentication::Builtin { attempts, .. } = &mut self.authentication {
            limits(attempts);
        }
        self
    }

    /// The same settings, with the apps that `settings` lets in. Does
    /// nothing when an identity provider keeps the accounts.
    pub fn with_apps(mut self, settings: AppSettings) -> Self {
        if let Authentication::Builtin { apps, .. } = &mut self.authentication {
            *apps = settings;
        }
        self
    }

    /// The same settings, with `provider` keeping the accounts, and
    /// trusted for an address only when its token says it has confirmed it.
    pub fn with_provider(self, provider: OidcSettings) -> Self {
        self.with_provider_trusted(provider, ProviderSettings::default())
    }

    /// The same settings, with `provider` keeping the accounts, and its
    /// tokens trusted as `sign_in` says.
    pub fn with_provider_trusted(self, provider: OidcSettings, sign_in: ProviderSettings) -> Self {
        Self {
            authentication: Authentication::Provider {
                tokens: provider,
                sign_in,
            },
            ..self
        }
    }

    /// The same settings, with `module` off, which never ran on its database
    /// or ran there before.
    pub fn without(self, module: &'static str, off: Off) -> Self {
        Self {
            off: self.off.and(module, off),
            ..self
        }
    }

    /// The same settings, for a process that answers no requests, and so
    /// checks no tokens: it starts while the identity provider cannot be
    /// reached.
    pub fn checking_no_tokens(self) -> Self {
        Self {
            checks_tokens: false,
            ..self
        }
    }
}

/// The adapters behind the ports that have more than one implementation.
struct Adapters {
    users: Arc<dyn UserRepository>,
    user_changes: Arc<dyn UserChangeLog>,
    user_erasures: Arc<dyn UserErasures>,
    files: Arc<dyn FileRepository>,
    file_changes: Arc<dyn FileChangeLog>,
    /// `None` only where the files module is not built.
    blobs: Option<Arc<dyn BlobStore>>,
    features: Arc<dyn FeatureStore>,
    feature_changes: Arc<dyn FeatureChangeLog>,
    notifications: Arc<dyn NotificationRepository>,
    email: Arc<dyn EmailSender>,
    policies: Arc<dyn PolicyRepository>,
    roles: Arc<dyn RoleRepository>,
    groups: Arc<dyn GroupRepository>,
    grants: Arc<dyn GrantRepository>,
    policy_source: Arc<dyn PolicySource>,
    stored_grants: Arc<dyn StoredGrants>,
    access_changes: Arc<dyn AccessChangeLog>,
    credentials: Arc<dyn CredentialRepository>,
    refresh_tokens: Arc<dyn RefreshTokenRepository>,
    one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    passwords: Arc<dyn PasswordHasher>,
    external_identities: Arc<dyn ExternalIdentityRepository>,
    service_accounts: Arc<dyn ServiceAccountRepository>,
    client_secrets: Arc<dyn ClientSecretRepository>,
    connected_apps: Arc<dyn ConnectedAppRepository>,
    app_documents: Arc<dyn AppDocuments>,
    identity_changes: Arc<dyn IdentityChangeLog>,
    revoked_tokens: Arc<dyn RevokedTokens>,
    attempts: Arc<dyn AttemptLimiter>,
    job_queue: Arc<dyn JobQueue>,
    dead_jobs: Arc<dyn DeadJobRepository>,
    job_changes: Arc<dyn JobChangeLog>,
    job_keys: Arc<dyn UniqueKeys>,
    job_schedules: Arc<dyn Schedules>,
}

/// What [`Program::in_memory`] builds the modules with, each part as a test
/// needs it. By default:
///
/// ```
/// # use framework::InMemory;
/// let with = InMemory {
///     // settings: Settings::for_tests().with_provider(…),
///     ..InMemory::default()
/// };
/// ```
pub struct InMemory {
    /// [`Settings::for_tests`].
    pub settings: Settings,
    /// Where an email goes once it is sent: a mailbox that nobody reads.
    pub email: Arc<dyn EmailSender>,
    /// Where file contents are kept: in memory.
    pub blobs: Arc<dyn BlobStore>,
    /// The system's.
    pub clock: Arc<dyn Clock>,
    /// The list of revoked access tokens: an empty one, that began long ago.
    pub revoked_tokens: Arc<dyn RevokedTokens>,
    /// What apps say of themselves: none says anything.
    pub app_documents: Arc<dyn AppDocuments>,
}

impl Default for InMemory {
    fn default() -> Self {
        Self {
            settings: Settings::for_tests(),
            email: Arc::new(InMemoryMailbox::default()),
            blobs: Arc::new(InMemoryBlobStore::default()),
            clock: Arc::new(SystemClock),
            revoked_tokens: Arc::new(InMemoryRevokedTokens::default()),
            app_documents: Arc::new(InMemoryAppDocuments::default()),
        }
    }
}

/// What one of the project's modules keeps its data in, the key that
/// encrypts some of it, and the module's cache.
struct Stores {
    database: Option<Database>,
    keys: Option<ModuleKeys>,
    cache: Arc<dyn Cache>,
}

/// What the `clear-grants` command runs, on the access module's `database` and
/// with its `keys`, and nothing else. The tenants, if there are any, have what
/// is `shipped`.
pub(crate) fn clear_grants(
    database: Database,
    keys: ModuleKeys,
    shipped: Option<Arc<Shipped>>,
) -> ClearGrants {
    let store = PgAccessStore::new(database, keys).with_tenants(shipped.unwrap_or_default());
    ClearGrants::new(Arc::new(store), Arc::new(SystemClock))
}

impl Program {
    /// Production wiring: each module's Postgres stores on its database,
    /// and its cache, from `resources`, as [`Self::resources`] gives them;
    /// revoked access tokens, and the counts of attempts, on the identity
    /// module's cache server, or in its database without one; Argon2
    /// with the recommended settings, `email` to send email, `blobs` to
    /// keep file contents, which it may lack only where the files module is
    /// off and never ran, and `job_queue` for jobs to wait in (dead jobs
    /// stay in the jobs module's database). Each module that encrypts
    /// something gets a key of its own, made if its database holds none.
    /// Installs the built-in roles and policies once every module is built,
    /// so the migrations must have run.
    pub async fn postgres(
        &self,
        resources: &Resources,
        email: Arc<dyn EmailSender>,
        blobs: Option<Arc<dyn BlobStore>>,
        job_queue: Arc<dyn JobQueue>,
        settings: &Settings,
        clock: Arc<dyn Clock>,
    ) -> anyhow::Result<Modules> {
        let database =
            |module: &str| -> anyhow::Result<Database> { Ok(resources.module(module)?.database) };
        ensure!(
            resources.has_tenants() == self.has_tenants(&settings.off),
            "the modules' databases and the tenants' switch disagree: give what \
             Program::resources returns"
        );
        self.check()?;
        let mut keys = BTreeMap::new();
        for manifest in self.manifests() {
            let (module, protected) = (manifest.name, manifest.protected);
            // One that is off and never ran has no table to keep a key in.
            if !protected.is_empty() && settings.off.is_built(module) {
                let started =
                    ModuleKeys::start(module, database(module)?, protected, &settings.encryption);
                keys.insert(module, manifest.told_of_migrations(started.await?));
            }
        }
        report_previous_root_keys(&settings.encryption, keys.values()).await?;
        let own_keys = |module: &str| {
            let listed = keys.get(module).cloned();
            listed.with_context(|| format!("the {module} module encrypts and signs nothing"))
        };
        let mut access = PgAccessStore::new(database("access")?, own_keys("access")?);
        if let Some(shipped) = self.shipped_to_tenants(&settings.off)? {
            access = access.with_tenants(shipped);
        }
        let features = PgFeatureStore::new(database("features")?);
        let users = PgUserRepository::new(database("users")?, own_keys("users")?);
        // None where the module is off and never ran.
        let files = PgFileRepository::new(database(FILES)?, keys.get(FILES).cloned());
        let dead_jobs = PgDeadJobRepository::new(database("jobs")?, own_keys("jobs")?);
        let (identity, identity_keys) = (database("identity")?, own_keys("identity")?);
        let identity_cache = resources.module("identity")?.cache_server;
        // Apart from the list of revoked tokens, which each signed-in
        // request asks: anyone can make attempts, as many at once as they
        // like, and neither their counts nor what each asks the list before
        // it gets a token must hold it up (ADR 0084).
        let attempt_counts = resources.cache_server_apart("identity")?;
        let list_begins = resources.cache_server_apart("identity")?;
        let service_accounts = PgServiceAccountStore::new(identity.clone(), identity_keys.clone());
        let revoked_tokens = revoked_tokens(
            identity_cache.zip(list_begins),
            identity.clone(),
            &settings.authentication,
            &*clock,
        );
        let attempts = attempt_limiter(attempt_counts, identity.clone(), &settings.authentication);
        let adapters = Adapters {
            users: Arc::new(users.clone()),
            user_changes: Arc::new(users.clone()),
            user_erasures: Arc::new(users),
            files: Arc::new(files.clone()),
            file_changes: Arc::new(files),
            blobs,
            features: Arc::new(features.clone()),
            feature_changes: Arc::new(features),
            notifications: Arc::new(PgNotificationRepository::new(
                database("notifications")?,
                own_keys("notifications")?,
            )),
            email,
            policies: Arc::new(access.clone()),
            roles: Arc::new(access.clone()),
            groups: Arc::new(access.clone()),
            grants: Arc::new(access.clone()),
            access_changes: Arc::new(access.clone()),
            stored_grants: Arc::new(access.clone()),
            policy_source: Arc::new(access),
            credentials: Arc::new(PgCredentialRepository::new(
                identity.clone(),
                identity_keys.clone(),
            )),
            refresh_tokens: Arc::new(PgRefreshTokenRepository::new(
                identity.clone(),
                identity_keys.clone(),
            )),
            one_time_tokens: Arc::new(PgOneTimeTokenRepository::new(
                identity.clone(),
                identity_keys.clone(),
            )),
            passwords: Arc::new(Argon2PasswordHasher::recommended()),
            external_identities: Arc::new(PgExternalIdentityRepository::new(
                identity.clone(),
                identity_keys.clone(),
            )),
            connected_apps: Arc::new(PgConnectedAppRepository::new(identity, identity_keys)),
            app_documents: match app_documents(settings)? {
                Some(documents) => Arc::new(documents),
                None => Arc::new(InMemoryAppDocuments::default()),
            },
            service_accounts: Arc::new(service_accounts.clone()),
            identity_changes: Arc::new(service_accounts.clone()),
            client_secrets: Arc::new(service_accounts),
            attempts,
            revoked_tokens,
            job_queue,
            dead_jobs: Arc::new(dead_jobs.clone()),
            job_changes: Arc::new(dead_jobs),
            // Whatever the queue, unique keys and schedules stay in the jobs
            // database.
            job_keys: Arc::new(PgUniqueKeys::new(database("jobs")?, own_keys("jobs")?)),
            job_schedules: Arc::new(PgSchedules::new(database("jobs")?)),
        };
        let stores = |module: &str| -> anyhow::Result<Stores> {
            let resources = resources.module(module)?;
            Ok(Stores {
                database: Some(resources.database),
                keys: keys.get(module).cloned(),
                cache: resources.cache,
            })
        };
        self.wire(adapters, &stores, settings, clock).await
    }

    /// Everything in memory, with the cheapest password hashing: for tests,
    /// and for trying the API without a database. Fails where a module does
    /// not start, as when the settings name an identity provider that
    /// cannot be reached.
    pub async fn in_memory(&self, with: InMemory) -> anyhow::Result<Modules> {
        self.in_memory_with(InMemoryAccessStore::default(), with)
            .await
    }

    /// [`Program::in_memory`], with the roles and policies that `access`
    /// holds.
    async fn in_memory_with(
        &self,
        mut access: InMemoryAccessStore,
        with: InMemory,
    ) -> anyhow::Result<Modules> {
        choose_crypto_provider();
        let InMemory {
            settings,
            email,
            blobs,
            clock,
            revoked_tokens,
            app_documents,
        } = with;
        if let Some(shipped) = self.shipped_to_tenants(&settings.off)? {
            access = access.with_tenants(shipped);
        }
        let features = InMemoryFeatureStore::default();
        // Its erasures end, and stop holding their ids, by the clock the
        // tests set, as a database's would.
        let users = InMemoryUserRepository::with_clock(clock.clone());
        let files = InMemoryFileRepository::default();
        let dead_jobs = InMemoryDeadJobRepository::default();
        let service_accounts = InMemoryServiceAccountStore::default();
        let credentials = InMemoryCredentialRepository::default();
        let refresh = InMemoryRefreshTokenRepository::default();
        let adapters = Adapters {
            users: Arc::new(users.clone()),
            user_changes: Arc::new(users.clone()),
            user_erasures: Arc::new(users),
            files: Arc::new(files.clone()),
            file_changes: Arc::new(files),
            blobs: Some(blobs),
            features: Arc::new(features.clone()),
            feature_changes: Arc::new(features),
            notifications: Arc::new(InMemoryNotificationRepository::default()),
            email,
            policies: Arc::new(access.clone()),
            roles: Arc::new(access.clone()),
            groups: Arc::new(access.clone()),
            grants: Arc::new(access.clone()),
            access_changes: Arc::new(access.clone()),
            stored_grants: Arc::new(access.clone()),
            policy_source: Arc::new(access),
            credentials: Arc::new(credentials.clone()),
            connected_apps: Arc::new(InMemoryConnectedAppRepository::new(
                refresh.clone(),
                service_accounts.clone(),
            )),
            app_documents,
            refresh_tokens: Arc::new(refresh.clone()),
            one_time_tokens: Arc::new(InMemoryOneTimeTokenRepository::new(credentials, refresh)),
            passwords: Arc::new(Argon2PasswordHasher::insecure_fast()),
            external_identities: Arc::new(InMemoryExternalIdentityRepository::default()),
            service_accounts: Arc::new(service_accounts.clone()),
            identity_changes: Arc::new(service_accounts.clone()),
            client_secrets: Arc::new(service_accounts),
            revoked_tokens,
            attempts: Arc::new(InMemoryAttemptLimiter::default()),
            job_queue: Arc::new(InMemoryJobQueue::default()),
            dead_jobs: Arc::new(dead_jobs.clone()),
            job_changes: Arc::new(dead_jobs),
            job_keys: Arc::new(InMemoryUniqueKeys::default()),
            job_schedules: Arc::new(InMemorySchedules::default()),
        };
        let has_tenants = self.has_tenants(&settings.off);
        let stores = |module: &str| -> anyhow::Result<Stores> {
            let cache: Arc<dyn Cache> = Arc::new(MemoryCache::default());
            Ok(Stores {
                database: None,
                keys: None,
                cache: if has_tenants && !self.is_the_deployments(module) {
                    Arc::new(PerTenant::new(cache))
                } else {
                    cache
                },
            })
        };
        self.wire(adapters, &stores, &settings, clock).await
    }

    /// Wires the framework's modules, then builds the project's. `stores`
    /// says what a module keeps its data in.
    async fn wire(
        &self,
        adapters: Adapters,
        stores: &(dyn Fn(&str) -> anyhow::Result<Stores> + Send + Sync),
        settings: &Settings,
        clock: Arc<dyn Clock>,
    ) -> anyhow::Result<Modules> {
        let off = &settings.off;
        self.check()?;
        self.check_off(off)?;
        graphql::check_fields(&self.project.fields())?;

        // Modules never depend on each other: where one needs another, a
        // bridge (crate::bridges) answers its port with the other's contract.

        let user_directory: Arc<dyn UserDirectory> =
            Arc::new(UserDirectoryService::new(adapters.users.clone()));

        // access: its authorizer decides what callers may do, in every
        // module, its own included, and what it denies is counted. Roles,
        // groups and policies go to the users module's users and the
        // identity module's service accounts, through a bridge.
        let service_account_directory = Arc::new(ServiceAccountDirectoryService::new(
            adapters.service_accounts.clone(),
        ));
        let catalog = self.catalog_without(off)?;
        let admins = settings.admins.clone();
        let admins = admins.map(|listed| Arc::new(Admins::new(listed, &catalog)));
        let policies = PolicyAuthorizer::new(adapters.policy_source, clock.clone())
            .with_admins(admins.clone())
            .with_tenants(Arc::new(catalog.clone()));
        let access = AccessUseCases::new(
            Arc::new(CountedAuthorizer::new(Arc::new(policies))),
            AccessPorts {
                policies: adapters.policies,
                roles: adapters.roles,
                groups: adapters.groups,
                changes: adapters.access_changes,
                principals: Arc::new(UsersAndServiceAccounts::new(
                    user_directory.clone(),
                    service_account_directory.clone(),
                )),
                stored: adapters.stored_grants,
                clock: clock.clone(),
                admins,
            },
            catalog,
        );
        let authorizer = access.authorizer.clone();

        // jobs: modules queue work through kernel::Jobs, which this module
        // implements; the server's worker runs each job with the handler
        // its module gives.
        let jobs = JobsUseCases::new(
            authorizer.clone(),
            adapters.job_queue,
            adapters.dead_jobs,
            adapters.job_changes,
            adapters.job_keys,
            adapters.job_schedules,
            self.job_catalog_without(off)?,
            clock.clone(),
            settings.dead_job_retention,
        );
        let traced_jobs = TracedJobs::new(&jobs, settings.request_timeout);
        let queue: Arc<dyn Jobs> = Arc::new(traced_jobs.clone());

        // notifications: bridges queue other modules' messages through its
        // contract, and a job sends each.
        let notifications = NotificationsUseCases::new(
            adapters.notifications,
            adapters.email,
            queue.clone(),
            clock.clone(),
            settings.email_retention,
        );
        let notifier: Arc<dyn Notifier> =
            Arc::new(NotifierService::new(notifications.queue_email.clone()));

        // features: who each feature is on for. Modules ask through
        // kernel::FeatureFlags, so none of them depends on this one, and
        // what they ask is counted.
        let mut features = FeaturesUseCases::new(
            authorizer.clone(),
            adapters.features,
            adapters.feature_changes,
            self.feature_catalog_without(off)?,
            clock.clone(),
        );
        features.flags = Arc::new(CountedFlags::new(features.flags));
        // Those of a module that is off are off for the jobs that it still
        // runs.
        let features_of = |module: &str| -> Arc<dyn FeatureFlags> {
            if off.is_on(module) {
                features.flags.clone()
            } else {
                Arc::new(FeaturesOff)
            }
        };

        // The webhooks that other systems send to are the jobs module's too.
        // Each that a module declares is behind a feature, and takes nothing
        // without a secret in the settings (ADR 0227).
        let receive_webhook = ReceiveWebhook::new(
            authorizer.clone(),
            features.flags.clone(),
            self.webhook_catalog(off, &settings.environment)?,
            Arc::new(traced_jobs.clone()),
            Arc::new(CountedWebhooks::new()),
            clock.clone(),
        );

        // users: deleting one queues a job that erases their data in every
        // module, through the erasers collected below, and ends their
        // sessions at once, through a bridge to the identity module, which
        // lists them as its eraser does (ADR 0074). The job ends them too,
        // before it deletes the account (ADR 0144). Giving one another address
        // ends their sessions through the same bridge, with the links in
        // emails that went to the old one (ADR 0186). Another bridge to it
        // tells the ids of programs, which are no person's (ADR 0184).
        let token_revocation = Arc::new(TokenRevocationService::new(
            adapters.revoked_tokens.clone(),
            settings.request_timeout,
        ));
        let sessions_and_links = Arc::new(SessionsAndLinksService::new(
            adapters.one_time_tokens.clone(),
            adapters.revoked_tokens.clone(),
            queue.clone(),
            clock.clone(),
        ));
        // The erasure runs again once whatever was running when the account
        // went has ended: the longest request, or the longest try of a job,
        // of a module that another process runs too; and its user's id stays
        // refused for as long after it has ended, while a copy of its last
        // pass may still be erasing (ADR 0094).
        let longest_try = self.job_catalog()?.longest_timeout();
        let longest_run = settings.request_timeout.max(longest_try);
        let users = UsersUseCases::new(
            authorizer.clone(),
            adapters.users,
            adapters.user_changes,
            adapters.user_erasures,
            Arc::new(IdentityServiceAccounts::new(service_account_directory)),
            Arc::new(IdentityUserSessions::new(
                token_revocation,
                sessions_and_links,
            )),
            queue.clone(),
            clock.clone(),
            longest_run,
        );
        let user_registry: Arc<dyn UserRegistry> =
            Arc::new(UserRegistryService::new(users.register_user.clone()));

        // files: records and contents, each behind its own port; contents
        // are removed by a job, while the module is off too, and those that no
        // record names by a daily sweep, once a day has passed since the store
        // took them, and the longest that an upload may take (ADR 0164).
        let sweep_grace = TimeDelta::from_std(settings.request_timeout)
            .ok()
            .and_then(|timeout| timeout.checked_add(TimeDelta::days(1)))
            .context("APP_REQUEST_TIMEOUT_SECS is too long")?;
        let files = if off.is_built(FILES) {
            let blobs = adapters
                .blobs
                .context("the files module runs, and was given no store for its contents")?;
            let files = FilesUseCases::new(
                authorizer.clone(),
                adapters.files,
                adapters.file_changes,
                blobs,
                queue.clone(),
                features_of(FILES),
                clock.clone(),
                sweep_grace,
            );
            Some(if off.is_on(FILES) {
                files
            } else {
                files.while_off()
            })
        } else {
            None
        };

        // identity: its accounts are the users module's users, its emails
        // go to the notifications module's outbox, and a deleted service
        // account's grants are taken away by the access module, through
        // bridges. It keeps the accounts, or an identity provider does.
        let revoked_tokens = adapters.revoked_tokens.clone();
        let access_grants = Arc::new(AccessGrantsService::new(adapters.grants, clock.clone()));
        let grants = Arc::new(AccessPrincipalGrants::new(access_grants.clone()));
        // What identity keeps about a user, under either way of keeping
        // the accounts: a project may have moved from one to the other.
        // Its revocation outlasts a token that a refresh under way when the
        // account goes may still issue, within the request timeout.
        let identity_eraser = Arc::new(EraseUserIdentity::new(
            IdentityStores {
                credentials: adapters.credentials.clone(),
                refresh_tokens: adapters.refresh_tokens.clone(),
                one_time_tokens: adapters.one_time_tokens.clone(),
                external_identities: adapters.external_identities.clone(),
                connected_apps: adapters.connected_apps.clone(),
                revoked_tokens: adapters.revoked_tokens.clone(),
            },
            settings.request_timeout,
        ));
        let accounts = Arc::new(UsersAccounts::new(user_directory.clone(), user_registry));
        let (identity, password_resets) = match &settings.authentication {
            Authentication::Builtin {
                sessions,
                attempts,
                jwt_secret,
                jwt_previous_secrets,
                jwt_issuer,
                apps,
            } => {
                let mailer = self.identity_mailer(notifier.clone(), settings)?;
                // Each error names its setting, and a previous secret by
                // where it is in the list, never by its value.
                let access_tokens = JwtAccessTokens::new(jwt_secret.as_bytes(), jwt_issuer)
                    .context("invalid AUTH_JWT_SECRET")?
                    .accepting(jwt_previous_secrets)
                    .context("invalid AUTH_JWT_PREVIOUS_SECRETS")?;
                // Accepted until it is removed, so each start says so, and
                // how many, never which.
                let listed = jwt_previous_secrets.len();
                if listed > 0 {
                    tracing::warn!(
                        listed,
                        "AUTH_JWT_PREVIOUS_SECRETS is set: whoever knows a secret in it can \
                         sign a token for any user. Remove each one access-token lifetime after \
                         AUTH_JWT_SECRET replaced it"
                    );
                }
                let ports = IdentityPorts {
                    credentials: adapters.credentials,
                    refresh_tokens: adapters.refresh_tokens,
                    one_time_tokens: adapters.one_time_tokens,
                    passwords: adapters.passwords,
                    access_tokens: Arc::new(access_tokens),
                    accounts,
                    mailer,
                    authorizer: authorizer.clone(),
                    features: features.flags.clone(),
                    service_accounts: adapters.service_accounts,
                    client_secrets: adapters.client_secrets,
                    connected_apps: adapters.connected_apps,
                    app_documents: adapters.app_documents,
                    changes: adapters.identity_changes,
                    grants,
                    revoked_tokens: adapters.revoked_tokens,
                    jobs: queue.clone(),
                    attempts: Arc::new(CountedAttempts::new(adapters.attempts)),
                    clock: clock.clone(),
                    service: KnownWords::default().with([self.service().name, &settings.web_url]),
                };
                let use_cases = IdentityUseCases::new(
                    &ports,
                    *sessions,
                    attempts,
                    apps,
                    settings.request_timeout,
                );
                (use_cases, Some(SendPasswordReset::new(&ports)))
            }
            Authentication::Provider {
                tokens: provider,
                sign_in,
            } => {
                let context = || {
                    format!(
                        "setting up the identity provider {} (AUTH_OIDC_ISSUER)",
                        provider.issuer
                    )
                };
                // A process that answers requests takes none until it has
                // the keys: it does not start without them. Any other
                // reaches the provider only if it ever checks a token.
                let tokens = if settings.checks_tokens {
                    OidcTokens::discover(provider.clone())
                        .await
                        .with_context(context)?
                } else {
                    OidcTokens::new(provider.clone()).with_context(context)?
                };
                // Who may come in, each time: nothing else shows that the
                // variable's name was misspelled.
                match &provider.required_claim {
                    Some(required) => tracing::info!(
                        issuer = %provider.issuer,
                        claim = %required.claim,
                        value = %required.value,
                        "the identity provider keeps the accounts, and only people whose token \
                         has this claim, with this value, may come in (AUTH_OIDC_REQUIRED_CLAIM)"
                    ),
                    None => tracing::info!(
                        issuer = %provider.issuer,
                        "the identity provider keeps the accounts, and everyone with a good token \
                         may come in: AUTH_OIDC_REQUIRED_CLAIM is not set"
                    ),
                }
                let use_cases = IdentityUseCases::with_provider(
                    &ProviderPorts {
                        tokens: Arc::new(tokens),
                        identities: adapters.external_identities,
                        accounts,
                        clock: clock.clone(),
                    },
                    *sign_in,
                );
                (use_cases, None)
            }
        };
        // Its jobs list the revoked tokens that a flow could not (ADR 0093),
        // and send the links to reset a password (ADR 0146). Each kind has a
        // handler under either way of keeping the accounts.
        let identity_jobs =
            identity_application::job_handlers(revoked_tokens, password_resets, clock.clone());

        // The project's modules, each with what the ones above offer.
        let hosts = |module: &'static str| -> anyhow::Result<Host> {
            let Stores {
                database,
                keys,
                cache,
            } = stores(module)?;
            let on = off.is_on(module);
            Ok(Host {
                database,
                keys,
                cache,
                authorizer: authorizer.clone(),
                features: features_of(module),
                jobs: queue.clone(),
                clock: clock.clone(),
                users: user_directory.clone(),
                notifier: notifier.clone(),
                web_url: settings.web_url.clone(),
                on,
                environment: settings.environment.clone(),
                contracts: Vec::new(),
                off: Vec::new(),
            })
        };
        let (plugged, project) = self.project.build(&hosts, off).await?;

        // A deleted user's data is erased by every module that holds some,
        // in this order: identity first, so that their tokens stop before
        // the rest is erased, even where the deletion could not stop them
        // (ADR 0042, ADR 0074).
        let mut erasers: UserErasers = vec![
            ("identity", identity_eraser),
            ("access", access_grants),
            ("features", features.user_eraser()),
        ];
        erasers.extend(files.iter().map(|files| (FILES, files.user_eraser())));
        erasers.push(("notifications", notifications.user_eraser()));
        erasers.extend(project.erasers);
        for (module, _) in self.migrations() {
            if !off.is_built(module)
                && let Some(database) = stores(module)?.database
            {
                erasers.push((module, not_built(module, database)));
            }
        }
        // Each step, the users module's own included, gets a share of a try.
        let (own, erasers) = bounded_erasure(
            users.own_steps(),
            erasers,
            users_domain::jobs::ERASE_USER_DATA.timeout(),
        )?;
        let mut job_handlers = Handlers::default();
        if self.has_tenants(off) {
            job_handlers.with_tenants();
        }
        if let Some(files) = &files {
            job_handlers.add(files.job_handlers())?;
        }
        job_handlers.add(identity_jobs)?;
        job_handlers.add(users.job_handlers(own, erasers))?;
        job_handlers.add_at_most(settings.emails_at_once, notifications.job_handlers())?;
        for (module, given) in project.job_handlers {
            match given.at_once {
                Some(at_once) if off.is_on(module) => {
                    job_handlers.add_at_most(at_once, given.handlers)
                }
                Some(at_once) => job_handlers.add_at_most_while_off(at_once, given.handlers),
                None => job_handlers.add(given.handlers),
            }
            .with_context(|| format!("adding the {module} module's job handlers"))?;
        }
        // Turned off, a schedule stops at once: a job that waits goes too.
        for manifest in self.manifests() {
            for schedule in manifest.schedules {
                if let Some(feature) = schedule.feature() {
                    let features = features_of(manifest.name);
                    job_handlers.run_while_on(schedule.kind(), feature, features);
                }
            }
        }
        job_handlers.check(&jobs.catalog)?;

        // The admins' one list of every module's records of changes
        // (ADR 0047).
        let mut changes: ChangeSources = vec![
            ("access", access.change_records()),
            ("features", features.change_records()),
            ("users", users.change_records()),
            ("jobs", jobs.change_records()),
        ];
        changes.extend(files.iter().map(|files| (FILES, files.change_records())));
        changes.extend(
            identity
                .change_records()
                .map(|records| ("identity", records)),
        );
        changes.extend(project.changes);
        // Each new version of a module's key is in the module's table of
        // changes. One that offers its records lists it with them. Of any
        // other, such as identity behind a provider, the list shows this
        // alone: what else is in that table, its module keeps to itself.
        let mut keys = Vec::new();
        for manifest in self.manifests() {
            let module = manifest.name;
            if manifest.protected.is_empty() {
                continue;
            }
            let Some(own) = stores(module)?.keys else {
                continue;
            };
            if !changes.iter().any(|(listed, _)| *listed == module) {
                changes.push((module, keys::records(&own)));
            }
            keys.push(own);
        }
        if self.has_tenants(off) {
            let of_whom = |(module, records)| (module, self.records_of(module, records));
            changes = changes.into_iter().map(of_whom).collect();
        }
        let audit = AuditUseCases::new(authorizer.clone(), changes);

        // Last, once nothing above can stop the start any more: the release
        // that serves meanwhile goes by the same roles and policies.
        install_built_ins(&access).await?;

        Ok(Modules {
            users,
            files: files.filter(|_| off.is_on(FILES)),
            features,
            notifications,
            access,
            identity,
            jobs,
            receive_webhook,
            audit,
            job_handlers,
            queue: traced_jobs,
            schedules: self.schedules_without(off),
            user_directory,
            keys,
            plugged,
            service: self.service(),
            outermost: self.hooks.router.clone(),
        })
    }

    /// What writes the emails that verify an address and reset a password:
    /// the project's own, or else identity's.
    fn identity_mailer(
        &self,
        notifier: Arc<dyn Notifier>,
        settings: &Settings,
    ) -> anyhow::Result<Arc<dyn IdentityMailer>> {
        let Some(make) = &self.hooks.identity_mailer else {
            return Ok(Arc::new(EmailIdentityMailer::new(
                Arc::new(NotificationsEmailOutbox::new(notifier)),
                &settings.web_url,
            )));
        };
        make(MailerHost {
            notifier,
            web_url: settings.web_url.clone(),
            environment: settings.environment.clone(),
        })
        .context("making the project's identity mailer")
    }
}

/// Brings the stored built-in roles and policies in step with the code, and
/// logs what that changed, and what it left as it is.
async fn install_built_ins(access: &AccessUseCases) -> anyhow::Result<()> {
    let installed = access
        .install_built_ins
        .execute()
        .await
        .context("installing the built-in roles and policies")?;
    if !installed.is_empty() {
        tracing::info!(
            created = ?installed.created,
            updated = ?installed.updated,
            removed = ?installed.removed,
            "built-in roles and policies brought in step with the code"
        );
    }
    if !installed.unknown.is_empty() {
        tracing::warn!(
            unknown = ?installed.unknown,
            "built-in roles and policies that this build does not know are left as they \
             are: a newer build made them. If the code dropped a policy, retire it by name: \
             in the retired_policies of its module's MODULE_ACCESS, or with \
             Bento::retired_policies once the module is gone"
        );
    }
    if !installed.newer.is_empty() {
        tracing::warn!(
            newer = ?installed.newer,
            "built-in roles and policies that a later revision of them wrote are left as \
             they are, with what they allow: a newer build runs, or ran. To withdraw what \
             one of its policies allows, detach it from every role ({} detach-policy), \
             group, user and service account it is attached to, or roll forward",
            invoked_as()
        );
    }
    if !installed.stale.is_empty() {
        tracing::warn!(
            stale = ?installed.stale,
            "stored policies name actions, resources or keys that no module declares any \
             more, so a statement in them may never apply: fix or delete them"
        );
    }
    for (role, policy) in &installed.unattached {
        tracing::warn!(
            %role,
            %policy,
            "a role that this start created lacks a policy that ships with it: a server of \
             an older release, which does not attach it to that role, started at the same \
             moment and created it, or the policy was gone, and this start wrote it again. \
             Attach it ({} attach-policy <role> <policy>), unless an admin has just detached \
             it",
            invoked_as()
        );
    }
    Ok(())
}

/// The list of revoked access tokens (ADR 0026), which every instance
/// shares: on the identity module's cache server, or in its `database` when
/// there is none (ADR 0231). Whether that server may evict the list's
/// entries, [`check_eviction_policy`] asks, and whether it runs the list's
/// script, [`check_revocation_script`], and what reads the list,
/// [`check_revocation_reads`]; whether the database lets the list be read and
/// written, [`check_revocation_table`]. `cache_server` is that server over
/// two connections: the module's own, and one apart for what anyone who tries
/// to sign in has the server ask the list.
///
/// Behind an identity provider without a cache server, it is in this
/// process's memory: nothing reads it there, since the provider revokes its
/// own tokens, and nothing would delete what it holds from the database.
fn revoked_tokens(
    cache_server: Option<(RedisCache, RedisCache)>,
    database: Database,
    authentication: &Authentication,
    clock: &dyn Clock,
) -> Arc<dyn RevokedTokens> {
    if let Some((server, apart)) = cache_server {
        return Arc::new(RedisRevokedTokens::new(server).with_begin_apart(apart));
    }
    match authentication {
        Authentication::Builtin { .. } => Arc::new(PgRevokedTokens::new(database)),
        Authentication::Provider { .. } => {
            Arc::new(InMemoryRevokedTokens::starting_at(clock.now()))
        }
    }
}

/// What apps say of themselves, read where they are, over HTTPS, if the
/// settings let any in (ADR 0165). `None` otherwise: nothing asks then, and
/// the server needs no certificates of the system's to start.
fn app_documents(settings: &Settings) -> anyhow::Result<Option<HttpAppDocuments>> {
    match &settings.authentication {
        Authentication::Builtin { apps, .. } if apps.sign_in.is_some() => {
            let documents = HttpAppDocuments::new().context("the reader of apps' documents")?;
            Ok(Some(documents))
        }
        _ => Ok(None),
    }
}

/// Warns when the identity module's cache server may evict an entry of the
/// list of revoked access tokens (ADR 0026), which would let the token it
/// refuses back in until it expires: when the server says that its
/// `maxmemory-policy` is not `noeviction`, and when it does not say, as
/// ElastiCache and MemoryDB, which refuse `CONFIG`, do not. Without a
/// cache server, the list is in the module's database, and nothing is
/// asked. `serve` and `work`, which use the list, call it once as they
/// start; the other commands send the server no `CONFIG`. Neither warning
/// names the server's URL, which may hold a password.
pub async fn check_eviction_policy(cache_server: Option<&RedisCache>) {
    let Some(server) = cache_server else {
        return;
    };
    match server.eviction_policy().await.as_deref() {
        Some("noeviction") => {}
        Some(policy) => tracing::warn!(
            policy,
            "the identity module's cache server may evict keys when it runs out of memory, \
             and a revoked access token whose entry is evicted works again until it expires: \
             set maxmemory-policy to noeviction, or give the module a server of its own \
             (IDENTITY_CACHE_URL)"
        ),
        None => tracing::warn!(
            "the eviction policy of the identity module's cache server could not be read: it \
             refused CONFIG, as ElastiCache and MemoryDB do, or did not answer. A server that \
             evicts keys when it runs out of memory lets a revoked access token whose entry it \
             evicts work again until it expires: set maxmemory-policy to noeviction, and check \
             it where the server is configured, such as its parameter group, or give the \
             module a server of its own (IDENTITY_CACHE_URL)"
        ),
    }
}

/// Runs the script of the list of revoked access tokens on the identity
/// module's cache server, through [`RedisRevokedTokens::check`], on one key
/// of each kind that the list writes, `identity:revoked:session:<id>` and
/// `identity:revoked:principal:<id>`, each for a fresh id that no token
/// carries and for a second (ADR 0074). A server that refuses it on either,
/// as one whose ACL does not allow `EVAL`, or `PTTL` and `SET` on that kind
/// of key, does, would fail each sign-out, reset or change of a password,
/// reuse of a refresh token, revocation of a client secret, deletion of a
/// user or of a service account, and erasure until it is changed, and the
/// tokens they revoke would keep working until it is, and a job or a new
/// try lists them (ADR 0093): `serve` and `work`, which use the list, call
/// it once as they start, and stop on the error it returns, which names the
/// variable that set the server's URL, never the URL, and what the server
/// answered. It checks nothing else: what reads the list,
/// [`check_revocation_reads`] runs. A server that does not answer is no
/// refusal: it warns, and the command starts. Without a cache server, the
/// list is in the module's database, and nothing is run.
pub async fn check_revocation_script(cache_server: Option<&RedisCache>) -> Result<(), Unchecked> {
    let Some(server) = cache_server else {
        return Ok(());
    };
    match RedisRevokedTokens::new(server.clone()).check().await {
        Err(Unchecked::NoAnswer { cache, error }) => {
            tracing::warn!(
                cache = %cache,
                error,
                "the identity module's cache server did not answer as this process started, so \
                 whether it runs the script that lists revoked access tokens was not checked: \
                 each sign-out and deletion of a user fails while it does not answer"
            );
            Ok(())
        }
        outcome => outcome,
    }
}

/// Reads the list of revoked access tokens on the identity module's cache
/// server as the check of a token does, through
/// [`RedisRevokedTokens::check_reads`]: which run of the server answers,
/// `INFO` says, and when the list began and on which run, `MGET` reads, with
/// the entries of a session and a principal that no token carries. Then it
/// runs the script that begins the list on the run that answers, which
/// changes nothing where it began there already (ADR 0099). A server that
/// refuses to be read, as one whose ACL does not allow `INFO`, one of the
/// `@dangerous` commands, or one in cluster mode, does, or whose `INFO`
/// names no `run_id`, would fail every request with an access token. One
/// that refuses the script would leave each instance to begin the list for
/// itself, so each start of one would refuse every token issued before.
/// `serve` and `work` call it once as they start, after
/// [`check_revocation_script`], and stop on the error it returns, as they do
/// on that one's. `work` reads no token, but shares the server, and its
/// user, with `serve`. They call it only where this server keeps the
/// accounts: behind an identity provider, which revokes its own tokens,
/// nothing reads the list. A server that does not answer, or is a replica,
/// is no refusal: it warns, and the command starts. Without a cache server,
/// the list is in the module's database, and nothing is run:
/// [`check_revocation_table`] reads it there.
pub async fn check_revocation_reads(cache_server: Option<&RedisCache>) -> Result<(), Unchecked> {
    let Some(server) = cache_server else {
        return Ok(());
    };
    match RedisRevokedTokens::new(server.clone()).check_reads().await {
        Err(Unchecked::NoAnswer { cache, error }) => {
            tracing::warn!(
                cache = %cache,
                error,
                "the identity module's cache server did not answer as this process started, so \
                 whether the list of revoked access tokens can be read there was not checked: \
                 each request with an access token fails while it does not answer"
            );
            Ok(())
        }
        outcome => outcome,
    }
}

/// Reads the list of revoked access tokens in the identity module's
/// `database` as the check of a token does, has it begin where it has not,
/// and lists a fresh id that no token carries, for a second, through
/// [`PgRevokedTokens::check`]. A role that may not read the table, or write
/// to it, would fail every request with an access token, or each sign-out:
/// `serve` and `work` call it once as they start, where this server keeps
/// the accounts and the module has no cache server (ADR 0231), and stop on
/// the error it returns. `work` reads no token, but lists those that a
/// sign-out could not. They have just used the database, so that it does not
/// answer is an error too.
pub async fn check_revocation_table(database: &Database) -> Result<(), kernel::AppError> {
    PgRevokedTokens::new(database.clone()).check().await
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use utoipa_axum::router::OpenApiRouter;

    use super::*;
    use crate::{
        Module, NoFields, Parts,
        testing::{config, program},
    };

    /// A step of the erasure that never returns.
    struct Stalled;

    #[async_trait::async_trait]
    impl kernel::UserEraser for Stalled {
        async fn erase_user(&self, _: &kernel::ErasedUser) -> Result<(), kernel::AppError> {
            std::future::pending().await
        }
    }

    /// The users module's own steps, over no sessions and no account.
    fn own_steps() -> OwnSteps {
        let account = users_application::EraseAccount::new(
            Arc::new(InMemoryUserRepository::default()),
            Arc::new(kernel::SystemClock),
        );
        OwnSteps {
            sessions: Arc::new(kernel::testing::FakeUserEraser::new()),
            account: Arc::new(account),
        }
    }

    /// Runs a first pass of the erasure with steps bounded as `wire` bounds
    /// them, in a try of 20 milliseconds, and returns how it ended.
    async fn erase_with(own: OwnSteps, erasers: UserErasers) -> Result<(), kernel::AppError> {
        use kernel::{Job, JobHandler};
        let (own, erasers) = bounded_erasure(own, erasers, Duration::from_millis(20)).unwrap();
        let handler = users_application::EraseUserData::new(
            own,
            Arc::new(InMemoryUserRepository::default()),
            Arc::new(kernel::testing::FakeJobs::new()),
            Arc::new(kernel::SystemClock),
            erasers,
            Duration::from_secs(60),
        );
        let id = uuid::Uuid::now_v7();
        let job = Job::new(
            id,
            users_domain::jobs::ERASE_USER_DATA,
            format!(
                r#"{{"userId":"{id}","email":"ada@example.com","deletedAt":"2026-01-01T00:00:00Z"}}"#
            ),
            1,
            kernel::Timestamp::now(),
        );
        tokio::time::timeout(Duration::from_secs(2), handler.handle(&job))
            .await
            .expect("job did not stall")
    }

    #[tokio::test]
    async fn a_stalled_eraser_releases_the_job_to_run_the_next_module() {
        let next = Arc::new(kernel::testing::FakeUserEraser::new());

        let err = erase_with(
            own_steps(),
            vec![("stalled", Arc::new(Stalled)), ("next", next.clone())],
        )
        .await
        .unwrap_err();

        assert_eq!(err.kind(), kernel::ErrorKind::Internal);
        assert_eq!(next.erased().len(), 1);
    }

    #[tokio::test]
    async fn a_stalled_account_deletion_releases_the_job_to_run_the_modules() {
        let modules = Arc::new(kernel::testing::FakeUserEraser::new());
        let own = OwnSteps {
            account: Arc::new(Stalled),
            ..own_steps()
        };

        let err = erase_with(own, vec![("orders", modules.clone())])
            .await
            .unwrap_err();

        assert_eq!(err.kind(), kernel::ErrorKind::Internal);
        assert_eq!(modules.erased().len(), 1, "the modules erase all the same");
    }

    #[tokio::test]
    async fn sessions_whose_end_stalls_release_the_job_to_delete_the_account() {
        let account = Arc::new(kernel::testing::FakeUserEraser::new());
        let modules = Arc::new(kernel::testing::FakeUserEraser::new());
        let own = OwnSteps {
            sessions: Arc::new(Stalled),
            account: account.clone(),
        };

        erase_with(own, vec![("identity", modules.clone())])
            .await
            .expect("identity's step ends them");

        assert_eq!(account.erased().len(), 1, "the account goes");
        assert_eq!(modules.erased().len(), 1, "and what the modules hold");
    }

    /// The settings that `Settings::from_config` makes of an environment
    /// that holds `vars` and a database URL.
    fn settings_of(vars: &[(&str, &str)]) -> anyhow::Result<Settings> {
        Settings::from_config(&config(vars)?)
    }

    /// ADR 0230. What the setting may be, `platform` tests.
    #[test]
    fn the_required_claim_reaches_what_reads_the_providers_tokens() {
        let required = |vars: &[(&'static str, &'static str)]| {
            let provider = [
                ("AUTH_PROVIDER", "oidc"),
                ("AUTH_OIDC_ISSUER", "https://login.example.com"),
                ("AUTH_OIDC_AUDIENCE", "https://api.example.com"),
            ];
            let settings = settings_of(&[&provider[..], vars].concat()).unwrap();
            match settings.authentication {
                Authentication::Provider { tokens, .. } => tokens.required_claim,
                Authentication::Builtin { .. } => panic!("the provider keeps the accounts"),
            }
        };

        assert_eq!(required(&[]), None);
        let employees = [("AUTH_OIDC_REQUIRED_CLAIM", "cognito:groups=employees")];
        assert_eq!(
            required(&employees),
            Some(RequiredClaim {
                claim: "cognito:groups".to_owned(),
                value: "employees".to_owned(),
            })
        );
    }

    /// The limits on attempts of an environment that holds `vars`.
    fn attempts_of(vars: &[(&str, &str)]) -> AttemptLimits {
        match settings_of(vars).unwrap().authentication {
            Authentication::Builtin { attempts, .. } => *attempts,
            Authentication::Provider { .. } => panic!("this server keeps the accounts"),
        }
    }

    /// Whether `after` refuses an attempt at signing in as Ada once
    /// `before` has counted as many as one email may make.
    async fn counts_carry_over(before: &AttemptLimits, after: &AttemptLimits) -> bool {
        use identity_domain::{Attempt, AttemptFlow, AttemptLimit};
        let limiter = InMemoryAttemptLimiter::default();
        let at_ada = |limits: &AttemptLimits| {
            let limit = limits.sign_in.per_account.expect("a limit per email");
            let key = limits.keys.email(AttemptFlow::SignIn, "ada@example.com");
            [AttemptLimit { key, limit }]
        };
        let (counted, tried) = (at_ada(before), at_ada(after));
        for _ in 0..before.sign_in.per_account.expect("a limit").max.get() {
            let attempt = limiter.attempt(AttemptFlow::SignIn, &counted).await;
            assert_eq!(attempt.unwrap(), Attempt::Allowed);
        }
        let attempt = limiter.attempt(AttemptFlow::SignIn, &tried).await;
        matches!(attempt.unwrap(), Attempt::Refused { .. })
    }

    /// ADR 0085: a new `AUTH_JWT_SECRET` keeps the counts kept by
    /// `AUTH_ATTEMPTS_KEY`. Without it, they are kept by the JWT secret,
    /// as before, and a new one starts them again, unless the key is set
    /// to the secret that kept them.
    #[tokio::test]
    async fn the_attempts_key_keeps_the_counts_through_a_new_jwt_secret() {
        let (old, new, key) = ("secret".repeat(6), "hunter2".repeat(5), "token".repeat(7));
        let rotated = [
            ("AUTH_JWT_SECRET", new.as_str()),
            ("AUTH_JWT_PREVIOUS_SECRETS", old.as_str()),
        ];
        let with_key = |vars: &[(&'static str, &str)]| {
            let mut vars = vars.to_vec();
            vars.push(("AUTH_ATTEMPTS_KEY", key.as_str()));
            attempts_of(&vars)
        };

        let before = with_key(&[("AUTH_JWT_SECRET", old.as_str())]);
        let after = with_key(&rotated);
        assert!(counts_carry_over(&before, &after).await);

        let unset_before = attempts_of(&[("AUTH_JWT_SECRET", old.as_str())]);
        let unset_after = attempts_of(&rotated);
        assert!(
            !counts_carry_over(&unset_before, &unset_after).await,
            "without AUTH_ATTEMPTS_KEY, as before"
        );
        let mut switched = rotated.to_vec();
        switched.push(("AUTH_ATTEMPTS_KEY", old.as_str()));
        assert!(counts_carry_over(&unset_before, &attempts_of(&switched)).await);
    }

    #[test]
    fn an_attempts_key_too_short_or_published_stops_the_server_unshown() {
        let secret = "secret".repeat(6);

        for (key, why) in [
            ("hunter2", "AUTH_ATTEMPTS_KEY must be at least 32 bytes"),
            (
                "local-development-only-change-me-0123456789",
                "AUTH_ATTEMPTS_KEY is the example once published",
            ),
        ] {
            let err = settings_of(&[
                ("AUTH_JWT_SECRET", secret.as_str()),
                ("AUTH_ATTEMPTS_KEY", key),
            ])
            .err()
            .map(|err| format!("{err:#}"))
            .unwrap_or_default();

            assert!(err.contains(why), "{err}");
            assert!(!err.contains(key), "{err}");
        }
    }

    /// Without its root key, or with one that could not replace itself
    /// later, a server would lose what it encrypts.
    #[test]
    fn a_root_key_that_will_not_do_stops_the_server_unshown() {
        let (secret, short) = ("secret".repeat(6), "hunter2");
        let with_comma = format!("{},{}", "hunter2".repeat(5), "token".repeat(7));
        let with_blank = format!("{}\n", "hunter2".repeat(5));
        let good = "hunter2".repeat(5);

        for (key, previous, why) in [
            (
                "",
                "",
                "missing required environment variable APP_ENCRYPTION_KEY",
            ),
            (short, "", "APP_ENCRYPTION_KEY must be at least 32 bytes"),
            (&with_comma, "", "APP_ENCRYPTION_KEY has a comma in it"),
            (
                &with_blank,
                "",
                "APP_ENCRYPTION_KEY has a comma in it, or a blank",
            ),
            (
                &good,
                &format!("{good},{short}"),
                "number 2 of APP_ENCRYPTION_PREVIOUS_KEYS",
            ),
        ] {
            let refused = settings_of(&[
                ("AUTH_JWT_SECRET", &secret),
                ("APP_ENCRYPTION_KEY", key),
                ("APP_ENCRYPTION_PREVIOUS_KEYS", previous),
            ]);
            let said = refused.err().map(|err| format!("{err:#}"));

            let said = said.unwrap_or_default();
            assert!(said.contains(why), "{said}");
            assert!(!said.contains("hunter2"), "{said}");
        }
        let off = settings_of(&[
            ("AUTH_JWT_SECRET", &secret),
            ("APP_ENCRYPTION", "off"),
            ("APP_ENCRYPTION_KEY", ""),
        ]);
        off.expect("nothing to lock, as far as the settings tell");
    }

    /// The modules, in memory, of an environment that holds `vars`.
    async fn modules_of(vars: &[(&str, &str)]) -> anyhow::Result<Modules> {
        let with = InMemory {
            settings: settings_of(vars)?,
            ..InMemory::default()
        };
        program().build().in_memory(with).await
    }

    /// A module that stops the start: as it is built, for want of a setting,
    /// or once every module is, for want of a handler of its jobs.
    enum Stops {
        WithoutSetting,
        WithoutHandler,
    }

    const WORK: kernel::JobKind = kernel::JobKind::new("stops:Work");

    impl Module for Stops {
        type Query = NoFields;
        type Mutation = NoFields;

        fn manifest(&self) -> Manifest {
            Manifest::new("stops").jobs(&[WORK])
        }

        async fn build(&self, host: Host) -> anyhow::Result<Parts<NoFields, NoFields>> {
            if matches!(self, Self::WithoutSetting) {
                host.settings("STOPS").required::<String>("API_KEY")?;
            }
            Ok(Parts::new(OpenApiRouter::new(), NoFields(), NoFields()))
        }
    }

    /// Whoever holds a policy that the new release retires, or changes, needs
    /// it while the old release serves: until the new one starts.
    #[tokio::test]
    async fn a_start_that_fails_leaves_the_stored_policies_as_they_are() {
        let store = InMemoryAccessStore::default();
        let start = async |program: Program| {
            let started = program.in_memory_with(store.clone(), InMemory::default());
            let said = started.await.err().map(|err| format!("{err:#}"));
            (said, PolicyRepository::list(&store).await.unwrap().len())
        };

        let unset = start(program().module(Stops::WithoutSetting).build()).await;
        let unhandled = start(program().module(Stops::WithoutHandler).build()).await;
        let started = start(program().build()).await;

        let (said, installed) = (unset.0.unwrap_or_default(), unset.1);
        assert!(said.contains("STOPS_API_KEY"), "{said}");
        assert_eq!(installed, 0);
        let (said, installed) = (unhandled.0.unwrap_or_default(), unhandled.1);
        assert!(said.contains("stops:Work"), "{said}");
        assert_eq!(installed, 0);
        assert_eq!(started.0, None);
        assert!(started.1 > 0, "a start installs them");
    }

    /// ADR 0085, from the environment to the identity module: the access
    /// tokens of a secret that `AUTH_JWT_PREVIOUS_SECRETS` lists are read,
    /// and refused once it is not listed; a list that holds the current
    /// secret stops the modules, and names the setting and the secret's
    /// place, never its value.
    #[tokio::test]
    async fn auth_jwt_previous_secrets_reaches_the_identity_module() {
        use identity_domain::{AccessClaims, AccessTokens as _, Subject};
        let (old, new, other) = ("secret".repeat(6), "hunter2".repeat(5), "token".repeat(7));
        let now = kernel::Timestamp::now();
        let token = JwtAccessTokens::new(old.as_bytes(), "my-api")
            .unwrap()
            .sign(&AccessClaims {
                subject: Subject::User(uuid::Uuid::now_v7()),
                session: None,
                app: None,
                resource: None,
                issued_at: now,
                expires_at: now + TimeDelta::minutes(15),
            })
            .unwrap();
        let (listed, again) = (format!("{other}, {old}"), format!("{other},{new}"));

        let rotated = modules_of(&[
            ("AUTH_JWT_SECRET", new.as_str()),
            ("AUTH_JWT_PREVIOUS_SECRETS", listed.as_str()),
        ])
        .await
        .unwrap();
        let replaced = modules_of(&[("AUTH_JWT_SECRET", new.as_str())])
            .await
            .unwrap();
        let refused = modules_of(&[
            ("AUTH_JWT_SECRET", new.as_str()),
            ("AUTH_JWT_PREVIOUS_SECRETS", again.as_str()),
        ])
        .await;

        let read = rotated.identity.authenticate.execute(&token).await;
        assert!(read.is_ok(), "{read:?}");
        let read = replaced.identity.authenticate.execute(&token).await;
        assert!(read.is_err(), "{read:?}");
        let err = refused
            .err()
            .map(|err| format!("{err:#}"))
            .unwrap_or_default();
        assert_eq!(
            err,
            "invalid AUTH_JWT_PREVIOUS_SECRETS: previous JWT secret number 2 is the current \
             secret: list only the secrets that it replaced"
        );
    }

    /// ADR 0165, from the environment to the identity module's settings: the
    /// apps on the hosts that `AUTH_CONNECTED_APPS` names may ask, and only
    /// where it names one is any app's document read from the internet.
    #[test]
    fn auth_connected_apps_names_the_apps_that_may_ask() {
        let secret = "secret".repeat(6);
        let lets_in = |hosts| {
            let settings = settings_of(&[
                ("AUTH_JWT_SECRET", secret.as_str()),
                ("APP_PUBLIC_URL", "https://api.example.com"),
                ("AUTH_CONNECTED_APPS", hosts),
            ])?;
            let reads_documents = app_documents(&settings)?.is_some();
            match settings.authentication {
                Authentication::Builtin { apps, .. } => anyhow::Ok((apps.sign_in, reads_documents)),
                Authentication::Provider { .. } => panic!("this server keeps the accounts"),
            }
        };
        let app = |address| identity_domain::AppAddress::parse(address).unwrap();

        let (nobody, reads_documents) = lets_in("").unwrap();
        assert!(nobody.is_none() && !reads_documents, "{nobody:?}");

        let (named, reads_documents) = lets_in("claude.ai").unwrap();
        let named = named.expect("the apps of a host");
        assert!(reads_documents);
        assert_eq!(named.issuer, "https://api.example.com");
        assert!(named.allowed.allow(&app("https://claude.ai/app")));
        assert!(!named.allowed.allow(&app("https://evil.example/app")));

        let refused = lets_in("https://claude.ai").map_err(|err| format!("{err:#}"));
        let err = refused.expect_err("it is no host");
        assert!(err.contains("invalid AUTH_CONNECTED_APPS"), "{err}");
    }

    #[test]
    fn the_listing_of_revoked_tokens_is_tried_past_the_time_its_entries_last() {
        // A revocation is kept for a token's longest life and a minute.
        let entries_last = MAX_ACCESS_TOKEN_TTL + TimeDelta::minutes(1);
        let kind = identity_domain::jobs::LIST_REVOKED_TOKENS;
        // The waits after each try but the last, each as short as any job's
        // id makes it. The id and the try shorten a wait by one of 1,024
        // amounts, and the first 65,536 ids give each of them: the least of
        // their waits is the least that any id gets, the worst case, with no
        // sampling.
        let shortest = |attempt| {
            let waits: std::collections::BTreeSet<_> = (0..65_536)
                .map(|id| jobs_domain::JobId::from_uuid(uuid::Uuid::from_u128(id)))
                .map(|id| jobs_domain::retry_delay(id, attempt))
                .collect();
            assert_eq!(waits.len(), 1_024, "the waits after try {attempt}");
            waits.first().copied().expect("1,024 waits")
        };
        let waited = (1..kind.max_attempts())
            .map(shortest)
            .fold(TimeDelta::zero(), |sum, wait| sum + wait);
        assert!(
            waited >= entries_last + TimeDelta::hours(1),
            "its last try comes {waited} after its first for the unluckiest id: an hour past \
             its entries' time at least, for a worker whose clock is up to an hour behind"
        );
    }

    #[test]
    fn emails_get_a_quarter_of_the_connections_and_of_the_workers_slots_and_one_at_least() {
        let some = |count| NonZeroU32::new(count).unwrap();
        for (connections, jobs, emails) in [
            // The defaults.
            (10, 8, 2),
            (1, 8, 1),
            (7, 8, 1),
            (10, 3, 1),
            (100, 8, 2),
            (100, 64, 16),
            (40, 64, 10),
        ] {
            assert_eq!(
                emails_at_once(some(connections), some(jobs)),
                some(emails),
                "{connections} connections, {jobs} jobs"
            );
        }
    }

    /// It is the pool that they hold the connections of.
    #[test]
    fn the_size_of_the_outboxs_pool_says_how_many_emails_go_at_once() {
        let secret = "secret".repeat(6);
        let emails = |vars: &[(&'static str, &'static str)]| {
            let set = [
                ("AUTH_JWT_SECRET", secret.as_str()),
                ("JOBS_CONCURRENCY", "64"),
                ("DATABASE_MAX_CONNECTIONS", "20"),
                ("DATABASE_READ_URL", "postgres://replica/my_api"),
                ("DATABASE_READ_MAX_CONNECTIONS", "4"),
            ];
            let settings = settings_of(&[&set[..], vars].concat()).unwrap();
            settings.emails_at_once.get()
        };

        assert_eq!(emails(&[]), 5);
        assert_eq!(
            emails(&[
                ("NOTIFICATIONS_DATABASE_URL", "postgres://outbox/my_api"),
                ("NOTIFICATIONS_DATABASE_MAX_CONNECTIONS", "40"),
            ]),
            10
        );
    }

    #[test]
    fn an_access_token_may_live_an_hour_at_most() {
        assert_eq!(
            access_token_ttl(Duration::from_secs(900)).unwrap(),
            TimeDelta::minutes(15)
        );
        assert_eq!(
            access_token_ttl(Duration::from_secs(3600)).unwrap(),
            MAX_ACCESS_TOKEN_TTL
        );
        let err = access_token_ttl(Duration::from_secs(3601)).unwrap_err();
        assert!(err.to_string().contains("at most 3600"), "{err}");
    }

    #[test]
    fn a_session_may_last_ten_years_at_most() {
        assert_eq!(
            refresh_token_ttl(Duration::from_secs(2_592_000)).unwrap(),
            TimeDelta::days(30)
        );
        assert_eq!(
            refresh_token_ttl(MAX_REFRESH_TOKEN_TTL.to_std().unwrap()).unwrap(),
            MAX_REFRESH_TOKEN_TTL
        );
        for secs in [315_360_001, 9_999_999_999_999, u64::MAX] {
            let err = refresh_token_ttl(Duration::from_secs(secs)).unwrap_err();
            assert!(err.to_string().contains("at most 315360000"), "{err}");
        }
    }
}
