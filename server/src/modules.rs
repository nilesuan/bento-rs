use std::sync::Arc;

use access_application::{AccessPorts, AccessUseCases};
use access_domain::{Catalog, PolicyRepository, PolicySource, RoleRepository};
use access_infrastructure::{InMemoryAccessStore, PgAccessStore, UsersKnownUsers};
use anyhow::Context;
use chrono::TimeDelta;
use files_application::FilesUseCases;
use files_domain::{BlobStore, FileRepository};
use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository, PgFileRepository};
use identity_application::{IdentityPorts, IdentityUseCases, SessionSettings};
use identity_domain::{
    CredentialRepository, OneTimeTokenRepository, PasswordHasher, RefreshTokenRepository,
};
use identity_infrastructure::{
    Argon2PasswordHasher, InMemoryCredentialRepository, InMemoryOneTimeTokenRepository,
    InMemoryRefreshTokenRepository, JwtAccessTokens, NotificationsIdentityMailer,
    PgCredentialRepository, PgOneTimeTokenRepository, PgRefreshTokenRepository, UsersAccounts,
};
use kernel::Clock;
use notifications_application::{NotificationsUseCases, NotifierService};
use notifications_contracts::Notifier;
use notifications_domain::{EmailSender, NotificationRepository};
use notifications_infrastructure::{InMemoryNotificationRepository, PgNotificationRepository};
use orders_application::OrdersUseCases;
use orders_domain::{CustomerDirectory, OrderRepository};
use orders_infrastructure::{InMemoryOrderRepository, PgOrderRepository, UsersCustomerDirectory};
use platform::config::Config;
use sqlx::{PgPool, migrate::Migrator};
use users_application::{UserDirectoryService, UserRegistryService, UsersUseCases};
use users_contracts::{UserDirectory, UserRegistry};
use users_domain::UserRepository;
use users_infrastructure::{InMemoryUserRepository, PgUserRepository};

/// Every module's use cases, wired to concrete adapters.
///
/// Adding a module: build its use cases in [`Modules::wire`], add a field
/// here, then mount its routes and schema parts in `app.rs` and `graphql.rs`.
#[derive(Clone)]
pub struct Modules {
    pub users: UsersUseCases,
    pub orders: OrdersUseCases,
    pub files: FilesUseCases,
    pub notifications: NotificationsUseCases,
    pub access: AccessUseCases,
    pub identity: IdentityUseCases,
    /// The users module's contract, for the command line (`bento grant-role`).
    pub user_directory: Arc<dyn UserDirectory>,
}

/// What each module declares about authorization: the actions, resource
/// types and condition keys its policies may name, and the policies it
/// ships. Adding a module with use cases that authorize: add its
/// `authorization::MODULE_ACCESS` here.
pub fn catalog() -> anyhow::Result<Catalog> {
    Catalog::new([
        access_domain::authorization::MODULE_ACCESS,
        users_domain::authorization::MODULE_ACCESS,
        orders_domain::authorization::MODULE_ACCESS,
        files_domain::authorization::MODULE_ACCESS,
    ])
    .map_err(anyhow::Error::msg)
    .context("the modules' authorization declarations are inconsistent")
}

/// What the modules take from the configuration. Not `Debug`: it holds
/// the JWT secret.
#[derive(Clone)]
pub struct Settings {
    pub sessions: SessionSettings,
    /// Signs access tokens. At least 32 bytes.
    pub jwt_secret: String,
    pub jwt_issuer: String,
    /// The web app that links in emails point to.
    pub web_url: String,
}

impl Settings {
    pub fn from_config(config: &Config) -> anyhow::Result<Self> {
        let ttl = |duration, name| {
            TimeDelta::from_std(duration).with_context(|| format!("{name} is too large"))
        };
        Ok(Self {
            sessions: SessionSettings {
                access_token_ttl: ttl(config.auth.access_token_ttl, "AUTH_ACCESS_TOKEN_TTL_SECS")?,
                refresh_token_ttl: ttl(
                    config.auth.refresh_token_ttl,
                    "AUTH_REFRESH_TOKEN_TTL_SECS",
                )?,
            },
            jwt_secret: config.auth.jwt_secret.clone(),
            jwt_issuer: config.auth.jwt_issuer.clone(),
            web_url: config.http.web_url.clone(),
        })
    }

    /// For tests and demos. The secret is public: never use it to serve
    /// real users.
    pub fn for_tests() -> Self {
        Self {
            sessions: SessionSettings::default(),
            jwt_secret: "a public secret, for tests and demos only".to_owned(),
            jwt_issuer: "bento".to_owned(),
            web_url: "http://localhost:3000".to_owned(),
        }
    }
}

/// The adapters behind the ports that have more than one implementation.
struct Adapters {
    users: Arc<dyn UserRepository>,
    orders: Arc<dyn OrderRepository>,
    files: Arc<dyn FileRepository>,
    blobs: Arc<dyn BlobStore>,
    notifications: Arc<dyn NotificationRepository>,
    email: Arc<dyn EmailSender>,
    policies: Arc<dyn PolicyRepository>,
    roles: Arc<dyn RoleRepository>,
    policy_source: Arc<dyn PolicySource>,
    credentials: Arc<dyn CredentialRepository>,
    refresh_tokens: Arc<dyn RefreshTokenRepository>,
    one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    passwords: Arc<dyn PasswordHasher>,
}

impl Modules {
    /// Production wiring: Postgres stores, Argon2 with the recommended
    /// settings, `email` to send email and `blobs` to keep file contents.
    /// Installs the built-in roles and policies, so the migrations must have
    /// run.
    pub async fn postgres(
        pool: PgPool,
        email: Arc<dyn EmailSender>,
        blobs: Arc<dyn BlobStore>,
        settings: &Settings,
        clock: Arc<dyn Clock>,
    ) -> anyhow::Result<Self> {
        let access = PgAccessStore::new(pool.clone());
        let adapters = Adapters {
            users: Arc::new(PgUserRepository::new(pool.clone())),
            orders: Arc::new(PgOrderRepository::new(pool.clone())),
            files: Arc::new(PgFileRepository::new(pool.clone())),
            blobs,
            notifications: Arc::new(PgNotificationRepository::new(pool.clone())),
            email,
            policies: Arc::new(access.clone()),
            roles: Arc::new(access.clone()),
            policy_source: Arc::new(access),
            credentials: Arc::new(PgCredentialRepository::new(pool.clone())),
            refresh_tokens: Arc::new(PgRefreshTokenRepository::new(pool.clone())),
            one_time_tokens: Arc::new(PgOneTimeTokenRepository::new(pool)),
            passwords: Arc::new(Argon2PasswordHasher::recommended()),
        };
        Self::wire(adapters, settings, clock).await
    }

    /// Everything in memory, file contents included, with
    /// [`Settings::for_tests`] and the cheapest password hashing: for tests,
    /// and for trying the API without a database. Every email goes to
    /// `email` once delivered.
    pub async fn in_memory(email: Arc<dyn EmailSender>, clock: Arc<dyn Clock>) -> Self {
        let access = InMemoryAccessStore::default();
        let credentials = InMemoryCredentialRepository::default();
        let refresh = InMemoryRefreshTokenRepository::default();
        let adapters = Adapters {
            users: Arc::new(InMemoryUserRepository::default()),
            orders: Arc::new(InMemoryOrderRepository::default()),
            files: Arc::new(InMemoryFileRepository::default()),
            blobs: Arc::new(InMemoryBlobStore::default()),
            notifications: Arc::new(InMemoryNotificationRepository::default()),
            email,
            policies: Arc::new(access.clone()),
            roles: Arc::new(access.clone()),
            policy_source: Arc::new(access),
            credentials: Arc::new(credentials.clone()),
            refresh_tokens: Arc::new(refresh.clone()),
            one_time_tokens: Arc::new(InMemoryOneTimeTokenRepository::new(credentials, refresh)),
            passwords: Arc::new(Argon2PasswordHasher::insecure_fast()),
        };
        Self::wire(adapters, &Settings::for_tests(), clock)
            .await
            .expect("the in-memory modules start")
    }

    async fn wire(
        adapters: Adapters,
        settings: &Settings,
        clock: Arc<dyn Clock>,
    ) -> anyhow::Result<Self> {
        // notifications: other modules queue messages through its contract.
        let notifications =
            NotificationsUseCases::new(adapters.notifications, adapters.email, clock.clone());
        let notifier: Arc<dyn Notifier> =
            Arc::new(NotifierService::new(notifications.queue_email.clone()));

        let user_directory: Arc<dyn UserDirectory> =
            Arc::new(UserDirectoryService::new(adapters.users.clone()));

        // access: its authorizer decides what callers may do, in every
        // module. It checks that users exist through the users contract.
        let access = AccessUseCases::new(
            AccessPorts {
                policies: adapters.policies,
                roles: adapters.roles,
                source: adapters.policy_source,
                users: Arc::new(UsersKnownUsers::new(user_directory.clone())),
                clock: clock.clone(),
            },
            catalog()?,
        );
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
        let authorizer = access.authorizer.clone();

        // users
        let users = UsersUseCases::new(authorizer.clone(), adapters.users, clock.clone());
        let user_registry: Arc<dyn UserRegistry> =
            Arc::new(UserRegistryService::new(users.register_user.clone()));

        // orders: its CustomerDirectory port is answered through the users contract.
        let customers: Arc<dyn CustomerDirectory> =
            Arc::new(UsersCustomerDirectory::new(user_directory.clone()));
        let orders = OrdersUseCases::new(
            authorizer.clone(),
            adapters.orders,
            customers,
            clock.clone(),
        );

        // files: records and contents, each behind its own port.
        let files = FilesUseCases::new(authorizer, adapters.files, adapters.blobs, clock.clone());

        // identity: users and notifications, each through its contract.
        let access_tokens =
            JwtAccessTokens::new(settings.jwt_secret.as_bytes(), &settings.jwt_issuer)
                .context("invalid AUTH_JWT_SECRET")?;
        let identity = IdentityUseCases::new(
            &IdentityPorts {
                credentials: adapters.credentials,
                refresh_tokens: adapters.refresh_tokens,
                one_time_tokens: adapters.one_time_tokens,
                passwords: adapters.passwords,
                access_tokens: Arc::new(access_tokens),
                accounts: Arc::new(UsersAccounts::new(user_directory.clone(), user_registry)),
                mailer: Arc::new(NotificationsIdentityMailer::new(
                    notifier,
                    &settings.web_url,
                )),
                clock,
            },
            settings.sessions,
        );

        Ok(Self {
            users,
            orders,
            files,
            notifications,
            access,
            identity,
            user_directory,
        })
    }
}

/// Every module's migrations, in the order they run. Modules share no
/// tables, so the order does not matter.
pub fn migrators() -> [&'static Migrator; 6] {
    [
        &users_infrastructure::MIGRATOR,
        &orders_infrastructure::MIGRATOR,
        &files_infrastructure::MIGRATOR,
        &notifications_infrastructure::MIGRATOR,
        &access_infrastructure::MIGRATOR,
        &identity_infrastructure::MIGRATOR,
    ]
}
