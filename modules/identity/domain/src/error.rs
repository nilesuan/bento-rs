use kernel::AppError;

use crate::Password;

/// Everything that can go wrong in the identity domain.
///
/// The messages say as little as possible on purpose: a failed sign-in
/// does not say whether the email or the password was wrong.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdentityError {
    #[error("passwords must be {min} to {max} characters long", min = Password::MIN_CHARS, max = Password::MAX_CHARS)]
    WeakPassword,
    #[error("the email or the password is wrong")]
    InvalidCredentials,
    #[error("the access token is invalid or has expired; refresh it or sign in again")]
    InvalidToken,
    #[error("the refresh token is invalid, has expired or was already used; sign in again")]
    InvalidRefreshToken,
    #[error("this link is invalid, has expired or was already used")]
    InvalidLink,
    #[error("this account has a password already; sign in, or reset the password")]
    AccountExists,
}

/// Where the module's error codes are defined. Codes are part of the API:
/// never change one that has shipped.
impl From<IdentityError> for AppError {
    fn from(err: IdentityError) -> Self {
        let message = err.to_string();
        match err {
            IdentityError::WeakPassword => AppError::validation("identity.weak_password", message),
            IdentityError::InvalidCredentials => {
                AppError::unauthorized("identity.invalid_credentials", message)
            }
            IdentityError::InvalidToken => {
                AppError::unauthorized("identity.invalid_token", message)
            }
            IdentityError::InvalidRefreshToken => {
                AppError::unauthorized("identity.invalid_refresh_token", message)
            }
            IdentityError::InvalidLink => AppError::validation("identity.invalid_link", message),
            IdentityError::AccountExists => AppError::conflict("identity.account_exists", message),
        }
    }
}
