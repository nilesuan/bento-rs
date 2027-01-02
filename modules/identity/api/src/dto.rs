//! The wire types, shared by REST and GraphQL so the two APIs stay
//! identical. Requests that carry a password or a token do not derive
//! `Debug`, so they cannot end up in a log.

use async_graphql::{InputObject, SimpleObject};
use identity_application::{
    AppRequestView, ChangePasswordInput, ClientSecretView, ConnectedAppView, NewClientSecret,
    ResetPasswordInput, ReturnToApp, ServiceAccountView, Session, SignInInput, SignUpInput,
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
    /// 15 to 128 characters, and hard to guess.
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
    /// The new password: 15 to 128 characters, and hard to guess.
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
    /// The password that replaces it: 15 to 128 characters, and hard to
    /// guess.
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

/// Which app asks a person for their account, for what, and where it sends
/// them back to: what they need to know before they say yes.
// Not `Debug`: `decline_url` holds the app's `state`.
#[derive(Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct AppRequestDto {
    /// Who asks: the host of the app's address, with its port if it has one,
    /// such as `claude.ai`. The one thing here that is proved: the app's
    /// document was read there.
    pub host: String,
    /// What the app calls itself. Nothing proves it, so show it as just
    /// that, apart from words of your own: it may be a whole sentence.
    pub name: Option<String>,
    /// The part of the API that it asks for, by its address. There it could
    /// do whatever the person may, as them.
    pub resource: String,
    /// The host that the browser goes back to, with its port if it has one.
    pub returns_to: String,
    /// Whether that is a program on the person's own computer. Any program
    /// there can say that it is the app: ask the person whether they started
    /// this themselves.
    pub returns_to_this_computer: bool,
    /// Where the browser goes if the person says no: back to the app, which
    /// then knows it.
    pub decline_url: String,
}

impl From<AppRequestView> for AppRequestDto {
    fn from(request: AppRequestView) -> Self {
        Self {
            host: request.host,
            name: request.name,
            resource: request.resource,
            returns_to: request.returns_to,
            returns_to_this_computer: request.returns_to_this_computer,
            decline_url: request.decline_url,
        }
    }
}

/// Body of `POST /api/v1/auth/authorize`: whose account the app is let into.
/// It takes the password each time, from someone who is signed in too.
#[derive(Clone, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectAppRequest {
    pub email: String,
    pub password: String,
}

/// Where the browser of a person who let an app in goes next.
// Not `Debug`: the address holds the app's code.
#[derive(Clone, Serialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ReturnToAppDto {
    /// An address of the app's, with the code that it exchanges for its
    /// tokens, once, within a minute. Send the browser there at once.
    pub return_url: String,
}

impl From<ReturnToApp> for ReturnToAppDto {
    fn from(back: ReturnToApp) -> Self {
        Self {
            return_url: back.url,
        }
    }
}

/// An app, such as an AI assistant, that a person let into their account:
/// it calls one part of the API as them, until it is disconnected.
#[derive(Debug, Clone, Serialize, SimpleObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "ConnectedApp")]
pub struct ConnectedAppDto {
    pub id: Uuid,
    /// Whose account it is.
    pub user_id: Uuid,
    /// Whom the app is known as: the host of its address, with its port if
    /// it has one, such as `claude.ai`.
    pub host: String,
    /// What it called itself as it was let in. Nothing proves it.
    pub name: Option<String>,
    /// The part of the API that it may call, by its address.
    pub resource: String,
    /// The host that the browser went back to with its code, with its port
    /// if it has one: `localhost` or a loopback address was a program on the
    /// person's own computer.
    pub returns_to: String,
    pub connected_at: DateTime,
    /// When it last got a token: null if it never has.
    pub last_used_at: Option<DateTime>,
    /// When it ends, unless it gets another token before.
    pub expires_at: DateTime,
}

impl From<ConnectedAppView> for ConnectedAppDto {
    fn from(app: ConnectedAppView) -> Self {
        Self {
            id: app.id,
            user_id: app.user_id,
            host: app.host,
            name: app.name,
            resource: app.resource,
            returns_to: app.returns_to,
            connected_at: app.connected_at.into(),
            last_used_at: app.last_used_at.map(DateTime::from),
            expires_at: app.expires_at.into(),
        }
    }
}
