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
//! The flows that check or hash a password, send an email, or look up a
//! client secret count their attempts first, from the caller's address and
//! at the account they aim at, and refuse those past [`AttemptLimits`] with
//! `identity.too_many_attempts` (429, ADR 0038). They take the actor for its
//! address: they authorize nothing, since they prove who is calling. All
//! but [`ChangePassword`], whose caller has signed in: policies say who may
//! change their password (ADR 0155).
//!
//! When a user is deleted, [`TokenRevocationService`] stops their tokens as
//! the users module deletes the account, and [`EraseUserIdentity`] stops
//! them again and erases what the module keeps about them, whoever keeps
//! the accounts.
//!
//! A flow that ends sessions, and cannot list their access tokens as
//! revoked, queues a job that lists them once the list answers:
//! [`ListRevokedTokens`] runs it ([`job_handlers`], ADR 0093).
//!
//! [`RequestPasswordReset`] does the same for every address, whether an
//! account has it or not: it queues a job, and [`SendPasswordReset`], which
//! runs it, emails the link if one has (ADR 0146).

mod attempts;
mod authenticate;
mod change_password;
mod create_client_secret;
mod create_service_account;
mod credentials;
mod delete_expired_tokens;
mod delete_service_account;
mod directory;
mod erase_user;
mod get_service_account;
mod issue_service_token;
mod links;
mod list_changes;
mod list_client_secrets;
mod list_revoked_tokens;
mod list_service_accounts;
mod password_reset;
mod provider;
mod quiet;
mod refresh_session;
mod refresh_tokens;
mod revocations;
mod revoke_client_secret;
mod service_account_view;
mod sessions;
mod sign_in;
mod sign_out;
mod sign_out_other_sessions;
mod sign_up;
mod token_revocation;
mod verify_email;

use std::{sync::Arc, time::Duration};

use identity_domain::{
    AccessTokens, AttemptLimiter, ChangeLog, ClientSecretRepository, CredentialRepository,
    ExternalIdentityRepository, ExternalTokens, IdentityError, IdentityMailer,
    OneTimeTokenRepository, PasswordHasher, PrincipalGrants, RefreshTokenRepository, RevokedTokens,
    ServiceAccountRepository, UserAccounts,
    jobs::{LIST_REVOKED_TOKENS, SEND_PASSWORD_RESET},
};
use kernel::{AppError, Authorizer, ChangeRecords, Clock, JobHandler, JobKind, Jobs};

pub use attempts::{AttemptLimits, FlowLimits};
pub use authenticate::Authenticate;
pub use change_password::{ChangePassword, ChangePasswordInput};
pub use create_client_secret::CreateClientSecret;
pub use create_service_account::CreateServiceAccount;
pub use delete_expired_tokens::{DeleteExpiredTokens, DeletedTokens};
pub use delete_service_account::DeleteServiceAccount;
pub use directory::ServiceAccountDirectoryService;
pub use erase_user::{EraseUserIdentity, IdentityStores};
pub use get_service_account::GetServiceAccount;
pub use issue_service_token::IssueServiceToken;
pub use list_changes::ListChanges;
pub use list_client_secrets::ListClientSecrets;
pub use list_revoked_tokens::ListRevokedTokens;
pub use list_service_accounts::ListServiceAccounts;
pub use password_reset::{
    RequestPasswordReset, ResetPassword, ResetPasswordInput, SendPasswordReset,
};
pub use provider::ProviderSettings;
pub use refresh_session::RefreshSession;
pub use revoke_client_secret::RevokeClientSecret;
pub use service_account_view::{
    ClientSecretView, NewClientSecret, ServiceAccountView, ServiceToken,
};
pub use sessions::{MAX_ACCESS_TOKEN_TTL, MAX_REFRESH_TOKEN_TTL, Session, SessionSettings};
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
    pub service_accounts: Arc<dyn ServiceAccountRepository>,
    pub client_secrets: Arc<dyn ClientSecretRepository>,
    /// The records of who created and deleted service accounts, and
    /// created and revoked their secrets (ADR 0041).
    pub changes: Arc<dyn ChangeLog>,
    /// What deleted service accounts were given to do, to take away.
    pub grants: Arc<dyn PrincipalGrants>,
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
    delete_expired_tokens: Option<DeleteExpiredTokens>,
}

impl IdentityUseCases {
    /// This server keeps the accounts: people sign up and in with a
    /// password, and it signs their access tokens. `limits` says how often
    /// each flow may be tried, and `request_timeout` how long a request may
    /// run (`APP_REQUEST_TIMEOUT_SECS`).
    pub fn new(
        ports: &IdentityPorts,
        settings: SessionSettings,
        limits: &AttemptLimits,
        request_timeout: Duration,
    ) -> Self {
        Self {
            authenticate: Authenticate::new(ports),
            accounts: Some(AccountUseCases::new(ports, settings, limits)),
            service_accounts: Some(ServiceAccountUseCases::new(
                ports,
                settings,
                limits,
                request_timeout,
            )),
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
            issue_service_token: IssueServiceToken::new(ports, settings, limits),
            list_changes: ListChanges::new(ports),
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
            reset_password: ResetPassword::new(ports),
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
