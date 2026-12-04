//! The wire types, shared by REST and GraphQL so the two APIs stay
//! identical. Requests that carry a password or a token do not derive
//! `Debug`, so they cannot end up in a log.

use async_graphql::{InputObject, SimpleObject};
use identity_application::{ResetPasswordInput, Session, SignInInput, SignUpInput};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Body of `POST /api/v1/auth/sign-up`, input of the `signUp` mutation.
#[derive(Clone, Deserialize, InputObject)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "SignUpInput")]
pub struct SignUpRequest {
    pub email: String,
    pub name: String,
    /// 12 to 128 characters.
    pub password: String,
}

impl From<SignUpRequest> for SignUpInput {
    fn from(request: SignUpRequest) -> Self {
        Self {
            email: request.email,
            name: request.name,
            password: request.password,
        }
    }
}

/// Body of `POST /api/v1/auth/sign-in`, input of the `signIn` mutation.
#[derive(Clone, Deserialize, InputObject)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "SignInInput")]
pub struct SignInRequest {
    pub email: String,
    pub password: String,
}

impl From<SignInRequest> for SignInInput {
    fn from(request: SignInRequest) -> Self {
        Self {
            email: request.email,
            password: request.password,
        }
    }
}

/// Body of `POST /api/v1/auth/reset-password`, input of the
/// `resetPassword` mutation.
#[derive(Clone, Deserialize, InputObject)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "ResetPasswordInput")]
pub struct ResetPasswordRequest {
    /// The token from the link in the reset email.
    pub token: String,
    /// The new password: 12 to 128 characters.
    pub password: String,
}

impl From<ResetPasswordRequest> for ResetPasswordInput {
    fn from(request: ResetPasswordRequest) -> Self {
        Self {
            token: request.token,
            password: request.password,
        }
    }
}

/// Body of `POST /api/v1/auth/refresh` and `POST /api/v1/auth/sign-out`.
/// The mutations take `refreshToken` as an argument.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RefreshTokenRequest {
    pub refresh_token: String,
}

/// Body of `POST /api/v1/auth/verify-email`. The mutation takes `token`
/// as an argument.
#[derive(Clone, Deserialize)]
pub struct LinkTokenRequest {
    /// The token from the link in the email.
    pub token: String,
}

/// Body of `POST /api/v1/auth/request-password-reset`. The mutation takes
/// `email` as an argument.
#[derive(Debug, Clone, Deserialize)]
pub struct EmailRequest {
    pub email: String,
}

/// The tokens of a session, returned by sign-up, sign-in and refresh. The
/// field names follow OAuth 2.0 token responses, in camelCase.
#[derive(Clone, Serialize, SimpleObject)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "Session")]
pub struct SessionDto {
    /// Send it with every request: `Authorization: Bearer <accessToken>`.
    pub access_token: String,
    /// Always `Bearer`.
    pub token_type: String,
    /// Seconds until the access token expires.
    pub expires_in: i64,
    /// Exchange it, once, for new tokens before the access token expires.
    pub refresh_token: String,
    pub user_id: Uuid,
    /// Whether the user has confirmed their email address.
    pub email_verified: bool,
}

impl From<Session> for SessionDto {
    fn from(session: Session) -> Self {
        Self {
            access_token: session.access_token,
            token_type: "Bearer".to_owned(),
            expires_in: session.expires_in_secs,
            refresh_token: session.refresh_token,
            user_id: session.user_id,
            email_verified: session.email_verified,
        }
    }
}
