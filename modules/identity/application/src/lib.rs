//! Identity use cases, one file each.
//!
//! [`Authenticate`] turns a request's access token into the
//! [`kernel::Actor`] every other use case checks; `framework` calls it for each
//! request. The rest are the account flows behind `/api/v1/auth/...`
//! ([`AccountUseCases`]), and service accounts: programs that exchange a
//! client secret for an access token ([`ServiceAccountUseCases`]).
//!
//! Who keeps the accounts is chosen once, by `framework`: this server, with
//! passwords and its own access tokens ([`IdentityUseCases::new`]), or an
//! identity provider such as Auth0 or Firebase, whose tokens it checks
//! ([`IdentityUseCases::with_provider`]). Then the account flows are the
//! provider's, and here they answer `identity.provider_managed`, as service
//! accounts do. Programs cannot call the API behind a provider until its
//! tokens are mapped to principals: the provider's machine-to-machine tokens
//! name no user, and are refused.
//!
//! Where the settings let apps in, people sign in to one, such as an AI
//! assistant, with their account here ([`AppSignInUseCases`], ADR 0165): the
//! app gets tokens for one part of the API, which it calls as them. They see
//! which apps they let in, and disconnect them ([`ConnectedAppUseCases`]).
//! Letting apps in is a feature, `identity_domain::features::CONNECTED_APPS`,
//! which is off until an admin turns it on. While it is off for someone,
//! their apps get nothing, and what they let in before waits for it.
//!
//! The flows that check or hash a password, send an email, or look up a
//! client secret count their attempts first, from the caller's address and
//! at the account they aim at, and refuse those past [`AttemptLimits`] with
//! `identity.too_many_attempts` (429, ADR 0038). They take the actor for its
//! address: they authorize nothing, since they prove who is calling. All
//! but [`ChangePassword`], whose caller has signed in: policies say who may
//! change their password (ADR 0155).
//!
//! A new password must be hard to guess, also for somebody who knows whose
//! it is ([`identity_domain::NewPassword::judge`], ADR 0229): signing up, a
//! reset and a change ask before they hash it. Signing in never does.
//!
//! When a user is deleted, [`TokenRevocationService`] stops their tokens as
//! the users module deletes the account, and [`EraseUserIdentity`] stops
//! them again and erases what the module keeps about them, whoever keeps
//! the accounts. When an operator gives a user another address,
//! [`SessionsAndLinksService`] ends their sessions, and the links in emails
//! that went to the old one (ADR 0186).
//!
//! A flow that ends sessions, and cannot list their access tokens as
//! revoked, queues a job that lists them once the list answers:
//! [`ListRevokedTokens`] runs it ([`job_handlers`], ADR 0093).
//!
//! [`RequestPasswordReset`] does the same for every address, whether an
//! account has it or not: it queues a job, and [`SendPasswordReset`], which
//! runs it, emails the link if one has (ADR 0146).

mod accounts;
mod app_request;
mod app_sessions;
mod app_settings;
mod attempts;
mod authenticate;
mod change_password;
mod connect_app;
mod create_client_secret;
mod create_service_account;
mod credentials;
mod delete_expired_tokens;
mod delete_service_account;
mod describe_app_request;
mod describe_app_sign_in;
mod directory;
mod disconnect_app;
mod erase_user;
mod exchange_app_code;
mod get_service_account;
mod issue_service_token;
mod links;
mod list_changes;
mod list_client_secrets;
mod list_connected_apps;
mod list_revoked_tokens;
mod list_service_accounts;
mod password_reset;
mod provider;
mod quiet;
mod refresh_app_session;
mod refresh_session;
mod refresh_tokens;
mod revocations;
mod revoke_client_secret;
mod service_account_view;
mod sessions;
mod sessions_and_links;
mod sign_in;
mod sign_out;
mod sign_out_other_sessions;
mod sign_up;
mod token_revocation;
mod verify_email;

use std::{sync::Arc, time::Duration};

use identity_domain::{
    AccessTokens, AppDocuments, AttemptLimiter, ChangeLog, ClientSecretRepository,
    ConnectedAppRepository, CredentialRepository, ExternalIdentityRepository, ExternalTokens,
    IdentityError, IdentityMailer, KnownWords, OneTimeTokenRepository, PasswordHasher,
    PrincipalGrants, RefreshTokenRepository, RevokedTokens, ServiceAccountRepository, UserAccounts,
    jobs::{LIST_REVOKED_TOKENS, SEND_PASSWORD_RESET},
};
use kernel::{AppError, Authorizer, ChangeRecords, Clock, FeatureFlags, JobHandler, JobKind, Jobs};

pub use app_request::AppRequest;
pub use app_sessions::AppTokens;
pub use app_settings::{AppSettings, AppSignInSettings};
pub use attempts::{AttemptLimits, FlowLimits};
pub use authenticate::{Authenticate, Caller};
pub use change_password::{ChangePassword, ChangePasswordInput};
pub use connect_app::{ConnectApp, ConnectAppInput, ReturnToApp};
pub use create_client_secret::CreateClientSecret;
pub use create_service_account::CreateServiceAccount;
pub use delete_expired_tokens::{DeleteExpiredTokens, DeletedTokens};
pub use delete_service_account::DeleteServiceAccount;
pub use describe_app_request::{AppRequestView, DescribeAppRequest};
pub use describe_app_sign_in::DescribeAppSignIn;
pub use directory::ServiceAccountDirectoryService;
pub use disconnect_app::DisconnectApp;
pub use erase_user::{EraseUserIdentity, IdentityStores};
pub use exchange_app_code::{AppCodeInput, ExchangeAppCode};
pub use get_service_account::GetServiceAccount;
pub use identity_domain::SessionId;
pub use issue_service_token::IssueServiceToken;
pub use list_changes::ListChanges;
pub use list_client_secrets::ListClientSecrets;
pub use list_connected_apps::{ConnectedAppView, ListConnectedApps};
pub use list_revoked_tokens::ListRevokedTokens;
pub use list_service_accounts::ListServiceAccounts;
pub use password_reset::{
    RequestPasswordReset, ResetPassword, ResetPasswordInput, SendPasswordReset,
};
pub use provider::ProviderSettings;
pub use refresh_app_session::{AppRefreshInput, RefreshAppSession};
pub use refresh_session::RefreshSession;
pub use revoke_client_secret::RevokeClientSecret;
pub use service_account_view::{
    ClientSecretView, NewClientSecret, ServiceAccountView, ServiceToken,
};
pub use sessions::{MAX_ACCESS_TOKEN_TTL, MAX_REFRESH_TOKEN_TTL, Session, SessionSettings};
pub use sessions_and_links::SessionsAndLinksService;
pub use sign_in::{SignIn, SignInInput};
pub use sign_out::SignOut;
pub use sign_out_other_sessions::SignOutOtherSessions;
pub use sign_up::{SignUp, SignUpInput};
pub use token_revocation::TokenRevocationService;
pub use verify_email::{ResendEmailVerification, VerifyEmail};

/// Every port the identity use cases need when this server keeps the
/// accounts, chosen by `framework`.
#[derive(Clone)]
pub struct IdentityPorts {
    pub credentials: Arc<dyn CredentialRepository>,
    pub refresh_tokens: Arc<dyn RefreshTokenRepository>,
    pub one_time_tokens: Arc<dyn OneTimeTokenRepository>,
    pub passwords: Arc<dyn PasswordHasher>,
    pub access_tokens: Arc<dyn AccessTokens>,
    pub accounts: Arc<dyn UserAccounts>,
    pub mailer: Arc<dyn IdentityMailer>,
    /// Decides who may change their password, and manage service accounts.
    pub authorizer: Arc<dyn Authorizer>,
    /// Says whose apps get in (`identity_domain::features`).
    pub features: Arc<dyn FeatureFlags>,
    pub service_accounts: Arc<dyn ServiceAccountRepository>,
    pub client_secrets: Arc<dyn ClientSecretRepository>,
    /// The records of who created and deleted service accounts, created and
    /// revoked their secrets, and connected and disconnected apps
    /// (ADR 0041).
    pub changes: Arc<dyn ChangeLog>,
    /// What deleted service accounts were given to do, to take away.
    pub grants: Arc<dyn PrincipalGrants>,
    /// The apps that people let into their accounts.
    pub connected_apps: Arc<dyn ConnectedAppRepository>,
    /// Reads what an app that asks says of itself.
    pub app_documents: Arc<dyn AppDocuments>,
    /// The access tokens refused before they expire. Every instance of the
    /// server must share it (ADR 0026).
    pub revoked_tokens: Arc<dyn RevokedTokens>,
    /// Queues the jobs that list revoked access tokens once the list
    /// answers, when a flow could not list them (ADR 0093), and those that
    /// send the links to reset a password (ADR 0146).
    pub jobs: Arc<dyn Jobs>,
    /// Counts the attempts that [`AttemptLimits`] hold the flows to. Every
    /// instance should share it (ADR 0038).
    pub attempts: Arc<dyn AttemptLimiter>,
    pub clock: Arc<dyn Clock>,
    /// What this service is called, and where its web app is: words that
    /// anyone may try, so that no new password may be made of them
    /// (ADR 0229). Not a port: the same in every instance.
    pub service: KnownWords,
}

/// Every port the identity use cases need when an identity provider keeps
/// the accounts, chosen by `framework`.
#[derive(Clone)]
pub struct ProviderPorts {
    /// Checks the provider's tokens.
    pub tokens: Arc<dyn ExternalTokens>,
    /// Which account each of the provider's users has here.
    pub identities: Arc<dyn ExternalIdentityRepository>,
    pub accounts: Arc<dyn UserAccounts>,
    pub clock: Arc<dyn Clock>,
}

/// The identity use cases, cloned into each transport (REST, GraphQL) and
/// into the server's authentication middleware.
#[derive(Clone)]
pub struct IdentityUseCases {
    pub authenticate: Authenticate,
    /// `None` when an identity provider keeps the accounts.
    accounts: Option<AccountUseCases>,
    /// `None` when an identity provider keeps the accounts.
    service_accounts: Option<ServiceAccountUseCases>,
    /// `None` when an identity provider keeps the accounts.
    connected_apps: Option<ConnectedAppUseCases>,
    /// `None` too when the settings let no app in.
    app_sign_in: Option<AppSignInUseCases>,
    /// `None` when an identity provider keeps the accounts.
    delete_expired_tokens: Option<DeleteExpiredTokens>,
}

impl IdentityUseCases {
    /// This server keeps the accounts: people sign up and in with a
    /// password, and it signs their access tokens. `limits` says how often
    /// each flow may be tried, `apps` which apps people may sign in to with
    /// their accounts, and `request_timeout` how long a request may run
    /// (`APP_REQUEST_TIMEOUT_SECS`).
    pub fn new(
        ports: &IdentityPorts,
        settings: SessionSettings,
        limits: &AttemptLimits,
        apps: &AppSettings,
        request_timeout: Duration,
    ) -> Self {
        let accounts = AccountUseCases::new(ports, settings, limits);
        let app_sign_in = apps.sign_in.as_ref().map(|app_sign_in| {
            AppSignInUseCases::new(
                ports,
                settings,
                limits,
                &accounts.sign_in,
                apps,
                app_sign_in,
            )
        });
        Self {
            authenticate: Authenticate::new(ports, apps),
            accounts: Some(accounts),
            service_accounts: Some(ServiceAccountUseCases::new(
                ports,
                settings,
                limits,
                apps,
                request_timeout,
            )),
            connected_apps: Some(ConnectedAppUseCases::new(ports)),
            app_sign_in,
            delete_expired_tokens: Some(DeleteExpiredTokens::new(ports, settings)),
        }
    }

    /// An identity provider keeps the accounts: it signs people up and in,
    /// and callers send its tokens. Each of its users gets an account here
    /// the first time they call, if the provider has confirmed their
    /// address. The account flows answer `identity.provider_managed`.
    pub fn with_provider(ports: &ProviderPorts, settings: ProviderSettings) -> Self {
        Self {
            authenticate: Authenticate::with_provider(ports, settings),
            accounts: None,
            service_accounts: None,
            connected_apps: None,
            app_sign_in: None,
            delete_expired_tokens: None,
        }
    }

    /// The account flows, or `identity.provider_managed` (404) when an
    /// identity provider keeps the accounts.
    pub fn accounts(&self) -> Result<&AccountUseCases, AppError> {
        self.accounts
            .as_ref()
            .ok_or_else(|| IdentityError::ProviderManaged.into())
    }

    /// Service accounts and their secrets, or `identity.provider_managed`
    /// (404) when an identity provider keeps the accounts: this server
    /// signs no tokens then.
    pub fn service_accounts(&self) -> Result<&ServiceAccountUseCases, AppError> {
        self.service_accounts
            .as_ref()
            .ok_or_else(|| IdentityError::ProviderManaged.into())
    }

    /// The apps that people let into their accounts, or
    /// `identity.provider_managed` (404) when an identity provider keeps the
    /// accounts: people connect apps there then.
    pub fn connected_apps(&self) -> Result<&ConnectedAppUseCases, AppError> {
        self.connected_apps
            .as_ref()
            .ok_or_else(|| IdentityError::ProviderManaged.into())
    }

    /// Signing in to an app, or `identity.provider_managed` (404) when an
    /// identity provider keeps the accounts, and
    /// `identity.connected_apps_off` (404) when the settings let no app in.
    pub fn app_sign_in(&self) -> Result<&AppSignInUseCases, AppError> {
        self.connected_apps()?;
        self.app_sign_in
            .as_ref()
            .ok_or_else(|| IdentityError::ConnectedAppsOff.into())
    }

    /// The sweep of the tokens that stopped working long ago, which
    /// `framework` runs every hour; `None` when an identity provider keeps the
    /// accounts, since this server then issues no tokens.
    pub fn delete_expired_tokens(&self) -> Option<&DeleteExpiredTokens> {
        self.delete_expired_tokens.as_ref()
    }

    /// The module's records of changes, for the audit module's one list of
    /// every module's (ADR 0047). `None` when an identity provider keeps
    /// the accounts, as the module's own list then answers
    /// `identity.provider_managed`.
    pub fn change_records(&self) -> Option<Arc<dyn ChangeRecords>> {
        self.service_accounts
            .as_ref()
            .map(|use_cases| use_cases.list_changes.records())
    }
}

/// Service accounts, their client secrets, and the exchange of a secret for
/// an access token: what this server does for programs that call it.
#[derive(Clone)]
pub struct ServiceAccountUseCases {
    pub list_service_accounts: ListServiceAccounts,
    pub create_service_account: CreateServiceAccount,
    pub get_service_account: GetServiceAccount,
    pub delete_service_account: DeleteServiceAccount,
    pub list_client_secrets: ListClientSecrets,
    pub create_client_secret: CreateClientSecret,
    pub revoke_client_secret: RevokeClientSecret,
    pub issue_service_token: IssueServiceToken,
    pub list_changes: ListChanges,
}

impl ServiceAccountUseCases {
    /// As [`IdentityUseCases::new`].
    pub fn new(
        ports: &IdentityPorts,
        settings: SessionSettings,
        limits: &AttemptLimits,
        apps: &AppSettings,
        request_timeout: Duration,
    ) -> Self {
        Self {
            list_service_accounts: ListServiceAccounts::new(ports),
            create_service_account: CreateServiceAccount::new(ports),
            get_service_account: GetServiceAccount::new(ports),
            delete_service_account: DeleteServiceAccount::new(ports, request_timeout),
            list_client_secrets: ListClientSecrets::new(ports),
            create_client_secret: CreateClientSecret::new(ports),
            revoke_client_secret: RevokeClientSecret::new(ports),
            issue_service_token: IssueServiceToken::new(ports, settings, limits, apps),
            list_changes: ListChanges::new(ports),
        }
    }
}

/// The apps that people let into their accounts: theirs to see and to
/// disconnect, also on a server that lets no more in.
#[derive(Clone)]
pub struct ConnectedAppUseCases {
    pub list_connected_apps: ListConnectedApps,
    pub disconnect_app: DisconnectApp,
}

impl ConnectedAppUseCases {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            list_connected_apps: ListConnectedApps::new(ports),
            disconnect_app: DisconnectApp::new(ports),
        }
    }
}

/// Signing in to an app with an account here (ADR 0165), as OAuth 2.1's
/// authorization code grant has it: the app opens a page, which says who
/// asks and takes the person's answer, and gets a code there, which it
/// exchanges for tokens.
///
/// Each asks whether the feature is on: for anyone at all, until the person
/// has signed in, and from then on for them.
#[derive(Clone)]
pub struct AppSignInUseCases {
    pub describe_app_sign_in: DescribeAppSignIn,
    pub describe_app_request: DescribeAppRequest,
    pub connect_app: ConnectApp,
    pub exchange_app_code: ExchangeAppCode,
    pub refresh_app_session: RefreshAppSession,
}

impl AppSignInUseCases {
    /// `sign_in` is the use case that signs people in here: letting an app
    /// in counts as an attempt at it.
    pub fn new(
        ports: &IdentityPorts,
        settings: SessionSettings,
        limits: &AttemptLimits,
        sign_in: &SignIn,
        apps: &AppSettings,
        app_sign_in: &AppSignInSettings,
    ) -> Self {
        Self {
            describe_app_sign_in: DescribeAppSignIn::new(ports, app_sign_in),
            describe_app_request: DescribeAppRequest::new(ports, limits, apps, app_sign_in),
            connect_app: ConnectApp::new(ports, sign_in, apps, app_sign_in),
            exchange_app_code: ExchangeAppCode::new(ports, settings, apps),
            refresh_app_session: RefreshAppSession::new(ports, settings, apps),
        }
    }
}

/// Signing up and in, sessions, passwords and email links: what this server
/// does when it keeps the accounts.
#[derive(Clone)]
pub struct AccountUseCases {
    pub sign_up: SignUp,
    pub sign_in: SignIn,
    pub refresh_session: RefreshSession,
    pub sign_out: SignOut,
    pub sign_out_other_sessions: SignOutOtherSessions,
    pub verify_email: VerifyEmail,
    pub resend_email_verification: ResendEmailVerification,
    pub request_password_reset: RequestPasswordReset,
    pub reset_password: ResetPassword,
    pub change_password: ChangePassword,
}

impl AccountUseCases {
    pub fn new(ports: &IdentityPorts, settings: SessionSettings, limits: &AttemptLimits) -> Self {
        Self {
            sign_up: SignUp::new(ports, settings, limits),
            sign_in: SignIn::new(ports, settings, limits),
            refresh_session: RefreshSession::new(ports, settings),
            sign_out: SignOut::new(ports),
            sign_out_other_sessions: SignOutOtherSessions::new(ports),
            verify_email: VerifyEmail::new(ports),
            resend_email_verification: ResendEmailVerification::new(ports, limits),
            request_password_reset: RequestPasswordReset::new(ports, limits),
            reset_password: ResetPassword::new(ports, limits),
            change_password: ChangePassword::new(ports, settings, limits),
        }
    }
}

/// The handlers of the module's jobs, `identity_domain::jobs::JOBS`, for
/// `framework` to give its worker: one for each kind, whoever keeps the
/// accounts, so that the jobs queued before a project moved to an identity
/// provider still run. `password_resets` is `None` where a provider keeps
/// them: the jobs that would email a link then end without sending any.
pub fn job_handlers(
    revoked_tokens: Arc<dyn RevokedTokens>,
    password_resets: Option<SendPasswordReset>,
    clock: Arc<dyn Clock>,
) -> Vec<(JobKind, Arc<dyn JobHandler>)> {
    let password_resets: Arc<dyn JobHandler> = match password_resets {
        Some(sends) => Arc::new(sends),
        None => Arc::new(password_reset::NoPasswordReset),
    };
    vec![
        (
            LIST_REVOKED_TOKENS,
            Arc::new(ListRevokedTokens::new(revoked_tokens, clock)),
        ),
        (SEND_PASSWORD_RESET, password_resets),
    ]
}

/// Test doubles and a harness shared by the use-case tests.
#[cfg(test)]
mod testing;
