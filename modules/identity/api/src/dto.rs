//! The wire types, shared by REST and GraphQL so the two APIs stay
//! identical. Requests that carry a password or a token do not derive
//! `Debug`, so they cannot end up in a log.

use async_graphql::{InputObject, SimpleObject};
use identity_application::{
    ChangePasswordInput, ClientSecretView, NewClientSecret, ResetPasswordInput, ServiceAccountView,
    Session, SignInInput, SignUpInput,
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;
use web::DateTime;

/// Body of `POST /api/v1/auth/sign-up`, input of the `signUp` mutation.
#[derive(Clone, Deserialize, InputObject, ToSchema)]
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
#[derive(Clone, Deserialize, InputObject, ToSchema)]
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
#[derive(Clone, Deserialize, InputObject, ToSchema)]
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

/// Body of `POST /api/v1/auth/change-password`, input of the
/// `changePassword` mutation.
#[derive(Clone, Deserialize, InputObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "ChangePasswordInput")]
pub struct ChangePasswordRequest {
    /// The password that the user signs in with now.
    pub current_password: String,
    /// The password that replaces it: 12 to 128 characters.
    pub new_password: String,
}

impl From<ChangePasswordRequest> for ChangePasswordInput {
    fn from(request: ChangePasswordRequest) -> Self {
        Self {
            current_password: request.current_password,
            new_password: request.new_password,
        }
    }
}

/// Body of `POST /api/v1/auth/refresh`, `POST /api/v1/auth/sign-out` and
/// `POST /api/v1/auth/sign-out-others`. The mutations take `refreshToken`
/// as an argument.
#[derive(Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct RefreshTokenRequest {
    pub refresh_token: String,
}

/// Body of `POST /api/v1/auth/verify-email`. The mutation takes `token`
/// as an argument.
#[derive(Clone, Deserialize, ToSchema)]
pub struct LinkTokenRequest {
    /// The token from the link in the email.
    pub token: String,
}

/// Body of `POST /api/v1/auth/request-password-reset`. The mutation takes
/// `email` as an argument.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct EmailRequest {
    pub email: String,
}

/// The tokens of a session, returned by sign-up, sign-in, refresh and a
/// change of password. The field names follow OAuth 2.0 token responses, in
/// camelCase.
#[derive(Clone, Serialize, SimpleObject, ToSchema)]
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

/// A service account: a program that calls the API on its own behalf.
#[derive(Debug, Clone, Serialize, SimpleObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "ServiceAccount")]
pub struct ServiceAccountDto {
    /// Also its OAuth client id.
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub created_at: DateTime,
}

impl From<ServiceAccountView> for ServiceAccountDto {
    fn from(account: ServiceAccountView) -> Self {
        Self {
            id: account.id,
            name: account.name,
            description: account.description,
            created_at: account.created_at.into(),
        }
    }
}

/// Body of `POST /api/v1/service-accounts`, input of the
/// `createServiceAccount` mutation.
#[derive(Debug, Clone, Deserialize, InputObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "CreateServiceAccountInput")]
pub struct CreateServiceAccountRequest {
    /// 1 to 63 characters: a lowercase letter, then lowercase letters,
    /// digits, `-` and `_`. Unique.
    pub name: String,
    /// What the service account is for.
    #[serde(default)]
    #[graphql(default)]
    pub description: String,
}

/// A client secret, as it is known once handed over: when it expires and
/// was last used. Never the secret, which is not kept.
#[derive(Debug, Clone, Serialize, SimpleObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "ClientSecret")]
pub struct ClientSecretDto {
    pub id: Uuid,
    pub created_at: DateTime,
    /// It stops working then: create the next one before.
    pub expires_at: DateTime,
    /// When it was last exchanged for an access token.
    pub last_used_at: Option<DateTime>,
}

impl From<ClientSecretView> for ClientSecretDto {
    fn from(secret: ClientSecretView) -> Self {
        Self {
            id: secret.id,
            created_at: secret.created_at.into(),
            expires_at: secret.expires_at.into(),
            last_used_at: secret.last_used_at.map(DateTime::from),
        }
    }
}

/// A new client secret, with the secret itself: returned this once, since
/// only its hash is kept.
// Not `Debug`, so that the secret cannot end up in a log.
#[derive(Clone, Serialize, SimpleObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "NewClientSecret")]
pub struct NewClientSecretDto {
    /// The secret's id, to revoke it later.
    pub id: Uuid,
    /// The OAuth client id: the service account's id.
    pub client_id: Uuid,
    /// The OAuth client secret. Keep it in a secret store.
    pub client_secret: String,
    pub created_at: DateTime,
    pub expires_at: DateTime,
}

impl From<NewClientSecret> for NewClientSecretDto {
    fn from(new: NewClientSecret) -> Self {
        Self {
            id: new.secret.id,
            client_id: new.service_account_id,
            client_secret: new.value,
            created_at: new.secret.created_at.into(),
            expires_at: new.secret.expires_at.into(),
        }
    }
}

/// Body of `POST /api/v1/service-accounts/{id}/secrets` (`{}` for the
/// defaults), input of the `createClientSecret` mutation.
#[derive(Debug, Clone, Default, Deserialize, InputObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "CreateClientSecretInput")]
pub struct CreateClientSecretRequest {
    /// How many days the secret works: 1 to 365, or 90 when left out.
    pub expires_in_days: Option<u32>,
}
