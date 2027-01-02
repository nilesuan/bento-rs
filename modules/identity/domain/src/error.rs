use kernel::{AppError, TimeDelta};

use crate::Weakness;

/// Everything that can go wrong in the identity domain.
///
/// The messages say as little as possible on purpose: a failed sign-in
/// does not say whether the email or the password was wrong.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdentityError {
    /// Says why, and never repeats the password.
    #[error(transparent)]
    WeakPassword(#[from] Weakness),
    #[error("the email or the password is wrong")]
    InvalidCredentials,
    /// Said to a signed-in user, of their own password, so it hides nothing.
    #[error("the current password is wrong")]
    WrongPassword,
    /// Whoever knew it could still sign in with it.
    #[error("the new password is the current one: choose another")]
    SamePassword,
    #[error("the access token is invalid or has expired; refresh it or sign in again")]
    InvalidToken,
    #[error("the refresh token is invalid, has expired or was already used; sign in again")]
    InvalidRefreshToken,
    #[error("this link is invalid, has expired or was already used")]
    InvalidLink,
    #[error(
        "accounts are kept by the identity provider: sign up, sign in and reset passwords there, \
         and send its token as `Authorization: Bearer <token>`"
    )]
    ProviderManaged,
    #[error("the identity provider sent no email address, and an account here needs one")]
    EmailRequired,
    #[error("confirm your email address with the identity provider first")]
    EmailUnverified,
    /// Names neither the claim that the server asks for nor its value.
    #[error(
        "this account may not use this API: whoever runs it lets in only some of the identity \
         provider's accounts"
    )]
    AccountNotAllowed,
    #[error(
        "a service account's name is 1 to 63 characters: a lowercase letter, then lowercase \
         letters, digits, `-` and `_`"
    )]
    InvalidServiceAccountName,
    #[error(
        "descriptions are at most 1000 characters, with no control character but line breaks and tabs"
    )]
    InvalidDescription,
    #[error("another service account has this name")]
    ServiceAccountNameTaken,
    #[error("there is no service account with this id")]
    UnknownServiceAccount,
    #[error("the service account has no client secret with this id")]
    UnknownClientSecret,
    #[error(
        "a service account has at most 2 client secrets that work: revoke one before you \
         create another"
    )]
    TooManyClientSecrets,
    #[error("a client secret works for 1 to 365 days")]
    InvalidSecretLifetime,
    #[error(
        "the client id or the client secret is wrong, or the secret has expired or was revoked"
    )]
    InvalidClient,
    #[error("this account has a password already; sign in, or reset the password")]
    AccountExists,
    #[error("the app did not ask as this server needs it to: {0}")]
    InvalidAppRequest(&'static str),
    #[error("the document that describes the app, at the app's own address, is no use: {0}")]
    UnreadableApp(&'static str),
    #[error("this server connects no apps to its accounts")]
    ConnectedAppsOff,
    #[error(
        "apps at this address may not ask people for their accounts here: whoever runs this \
         server has not named their host"
    )]
    AppNotAllowed,
    #[error("`resource` names nothing that this server gives tokens for")]
    InvalidTarget,
    /// Said the same whatever is wrong with it.
    #[error(
        "the code or the refresh token is invalid, has expired, was already used, or is not \
         this app's; connect the app again"
    )]
    InvalidGrant,
    #[error("there is no connected app with this id")]
    UnknownConnectedApp,
    /// Said the same whichever limit was reached, and whether or not the
    /// account exists.
    #[error("too many attempts: wait, then try again")]
    TooManyAttempts { retry_after: TimeDelta },
}

/// Where the module's error codes are defined. Codes are part of the API:
/// never change one that has shipped.
impl From<IdentityError> for AppError {
    fn from(err: IdentityError) -> Self {
        let message = err.to_string();
        match err {
            IdentityError::WeakPassword(_) => {
                AppError::validation("identity.weak_password", message)
            }
            IdentityError::InvalidCredentials => {
                AppError::unauthorized("identity.invalid_credentials", message)
            }
            // Not a 401, which says that the access token is no good: a
            // client would refresh it, and send the wrong password again.
            IdentityError::WrongPassword => {
                AppError::validation("identity.wrong_password", message)
            }
            IdentityError::SamePassword => AppError::validation("identity.same_password", message),
            IdentityError::InvalidToken => {
                AppError::unauthorized("identity.invalid_token", message)
            }
            IdentityError::InvalidRefreshToken => {
                AppError::unauthorized("identity.invalid_refresh_token", message)
            }
            IdentityError::InvalidLink => AppError::validation("identity.invalid_link", message),
            // The account flows do not exist on a server whose accounts an
            // identity provider keeps.
            IdentityError::ProviderManaged => {
                AppError::not_found("identity.provider_managed", message)
            }
            IdentityError::EmailRequired => AppError::forbidden("identity.email_required", message),
            IdentityError::EmailUnverified => {
                AppError::forbidden("identity.email_unverified", message)
            }
            // Not a 401: a client would get a new token, which is refused
            // too, and go on for ever.
            IdentityError::AccountNotAllowed => {
                AppError::forbidden("identity.account_not_allowed", message)
            }
            IdentityError::InvalidServiceAccountName => {
                AppError::validation("identity.invalid_service_account_name", message)
            }
            IdentityError::InvalidDescription => {
                AppError::validation("identity.invalid_description", message)
            }
            IdentityError::ServiceAccountNameTaken => {
                AppError::conflict("identity.service_account_name_taken", message)
            }
            IdentityError::UnknownServiceAccount => {
                AppError::not_found("identity.unknown_service_account", message)
            }
            IdentityError::UnknownClientSecret => {
                AppError::not_found("identity.unknown_client_secret", message)
            }
            IdentityError::TooManyClientSecrets => {
                AppError::conflict("identity.too_many_client_secrets", message)
            }
            IdentityError::InvalidSecretLifetime => {
                AppError::validation("identity.invalid_secret_lifetime", message)
            }
            IdentityError::InvalidClient => {
                AppError::unauthorized("identity.invalid_client", message)
            }
            IdentityError::AccountExists => AppError::conflict("identity.account_exists", message),
            IdentityError::InvalidAppRequest(_) => {
                AppError::validation("identity.invalid_app_request", message)
            }
            IdentityError::UnreadableApp(_) => {
                AppError::validation("identity.unreadable_app", message)
            }
            IdentityError::ConnectedAppsOff => {
                AppError::not_found("identity.connected_apps_off", message)
            }
            IdentityError::AppNotAllowed => {
                AppError::forbidden("identity.app_not_allowed", message)
            }
            IdentityError::InvalidTarget => {
                AppError::validation("identity.invalid_target", message)
            }
            IdentityError::InvalidGrant => {
                AppError::unauthorized("identity.invalid_grant", message)
            }
            IdentityError::UnknownConnectedApp => {
                AppError::not_found("identity.unknown_connected_app", message)
            }
            IdentityError::TooManyAttempts { retry_after } => AppError::too_many_requests(
                "identity.too_many_attempts",
                message,
                retry_after.to_std().unwrap_or_default(),
            ),
        }
    }
}
