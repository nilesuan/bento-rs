use axum::{
    Extension, Router,
    extract::{FromRef, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use identity_application::{IdentityUseCases, Session, SessionId};
use kernel::PageRequest;
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;
use web::{ApiResult, ChangeDto, ChangeQuery, CurrentActor, Json, PageDto, Path, Query};

use crate::{
    authorize,
    dto::{
        ChangePasswordRequest, ClientSecretDto, ConnectedAppDto, CreateClientSecretRequest,
        CreateServiceAccountRequest, EmailRequest, LinkTokenRequest, NewClientSecretDto,
        RefreshTokenRequest, ResetPasswordRequest, ServiceAccountDto, SessionDto, SignInRequest,
        SignUpRequest,
    },
    metadata::{self, METADATA_PATH},
    oauth::{self, Challenge},
    page::{self, AUTHORIZE_PATH},
};

/// The identity REST routes, mounted by `framework`. When an identity provider
/// keeps the accounts, each answers 404 `identity.provider_managed`.
///
/// None of the account flows needs an access token, except
/// `resend-verification` and `change-password`. Sign-up, sign-in,
/// `resend-verification`, `request-password-reset` and `change-password`
/// count their attempts, and answer 429 `identity.too_many_attempts` with
/// `Retry-After` past their limits; the others take a token that cannot be
/// guessed, and are not limited (ADR 0038):
///
/// - `POST /api/v1/auth/sign-up` creates an account and signs in (201)
/// - `POST /api/v1/auth/sign-in` starts a session
/// - `POST /api/v1/auth/refresh` exchanges a refresh token for new tokens
/// - `POST /api/v1/auth/sign-out` ends the session, access tokens
///   included, on every instance that shares the list of revoked tokens;
///   ADR 0026 gives the exceptions (204)
/// - `POST /api/v1/auth/sign-out-others` ends every other session of the
///   user, as `sign-out` ends one (204)
/// - `POST /api/v1/auth/verify-email` confirms the email address (204)
/// - `POST /api/v1/auth/resend-verification` emails a new link (204)
/// - `POST /api/v1/auth/request-password-reset` emails a reset link (202)
/// - `POST /api/v1/auth/reset-password` sets a new password (204)
/// - `POST /api/v1/auth/change-password` changes the caller's own password,
///   given the current one, ends every session of theirs, and starts a new
///   one (`identity:ChangePassword`, which `IdentityUserSelfService` allows
///   every user on themselves)
///
/// A service account exchanges a client secret for an access token, and an
/// app that a person let in its code or its refresh token, in OAuth's format
/// rather than this API's (see `oauth`). A service account's attempts are
/// counted too, per address, and past their limit it answers 429 with
/// `Retry-After` and OAuth's `{"error": "temporarily_unavailable"}`, not
/// `identity.too_many_attempts`:
///
/// - `POST /api/v1/auth/token` the client credentials grant, and an app's
///   authorization code and refresh token grants, form-encoded
///
/// Where the settings let apps in, the page where a person says yes or no to
/// one ([`oauth_router`]) calls these two, with the query that the app
/// opened it with (see `authorize`). They count their attempts, the first
/// against a limit of its own, the second with those of signing in. Where
/// they let none in, both answer 404 `identity.connected_apps_off`, and
/// until the feature `identity:ConnectedApps` is on, `feature.unavailable`:
///
/// - `GET  /api/v1/auth/authorize?<the app's request>` which app asks, and
///   for what
/// - `POST /api/v1/auth/authorize?<the app's request>` lets it in, with the
///   person's email and password (`identity:ConnectApp`)
///
/// A person sees and disconnects the apps that they let in, with
/// `IdentityConnectedApps`, the built-in policy that allows everyone the
/// action in brackets for their own:
///
/// - `GET    /api/v1/auth/connected-apps?userId&limit&after&before` a user's, by default the caller's own, the latest first (`identity:ListConnectedApps`, and again for each app on the page: one refused refuses the page)
/// - `DELETE /api/v1/auth/connected-apps/{id}` disconnects one, at once (`identity:DisconnectApp`, 204)
///
/// Managing service accounts needs the action in brackets, which the
/// built-in `AdministratorAccess` policy allows admins. `IdentitySelfService`
/// lets a service account read its own account and rotate its own secrets.
///
/// - `GET    /api/v1/service-accounts?limit&after&before` every service account, the newest first (`identity:ListServiceAccounts`, then `identity:ListServiceAccounts` and `identity:GetServiceAccount` for each account on the page: one refused refuses the page)
/// - `POST   /api/v1/service-accounts` creates one (`identity:CreateServiceAccount`, 201)
/// - `GET    /api/v1/service-accounts/{id}` one (`identity:GetServiceAccount`)
/// - `DELETE /api/v1/service-accounts/{id}` deletes one, its secrets and its grants (`identity:DeleteServiceAccount`, 204)
/// - `GET    /api/v1/service-accounts/{id}/secrets` its secrets that work, without the secrets (`identity:ListClientSecrets`)
/// - `POST   /api/v1/service-accounts/{id}/secrets` creates one, returned this once (`identity:CreateClientSecret`, 201)
/// - `DELETE /api/v1/service-accounts/{id}/secrets/{secret}` revokes one (`identity:RevokeClientSecret`, 204)
/// - `GET    /api/v1/identity/changes?actor&principal&resource&limit&after&before` who created
///   and deleted service accounts, created and revoked their secrets, and connected and
///   disconnected apps, and when, the newest first (`identity:ListChanges`)
///
/// Each route is registered with its entry in the OpenAPI document
/// (`routes!`), from its `#[utoipa::path]` (ADR 0078). The token
/// endpoint's form, credentials and errors are described by hand, with
/// OAuth's client credentials scheme ([`oauth::schemes`]), but without the
/// apps' schemes: no route of the document takes an app's token. It asks
/// for the credentials of `program`: that is its realm.
pub fn router(use_cases: IdentityUseCases, program: &str) -> OpenApiRouter {
    OpenApiRouter::with_openapi(oauth::schemes())
        .routes(routes!(oauth::token))
        .routes(routes!(
            authorize::describe_app_request,
            authorize::connect_app
        ))
        .routes(routes!(list_connected_apps))
        .routes(routes!(disconnect_app))
        .routes(routes!(list_service_accounts, create_service_account))
        .routes(routes!(get_service_account, delete_service_account))
        .routes(routes!(list_client_secrets, create_client_secret))
        .routes(routes!(revoke_client_secret))
        .routes(routes!(list_changes))
        .routes(routes!(sign_up))
        .routes(routes!(sign_in))
        .routes(routes!(refresh))
        .routes(routes!(sign_out))
        .routes(routes!(sign_out_others))
        .routes(routes!(verify_email))
        .routes(routes!(resend_verification))
        .routes(routes!(request_password_reset))
        .routes(routes!(reset_password))
        .routes(routes!(change_password))
        .with_state(Shared {
            use_cases,
            challenge: Challenge::new(program),
        })
}

/// What apps and people reach outside the REST API, at addresses of
/// OAuth's, mounted by `framework` beside it (ADR 0165):
///
/// - `GET /oauth/authorize` the page where a person lets an app into their
///   account, or says no
/// - `GET /.well-known/oauth-authorization-server` what an app reads to find
///   the page and the token endpoint
///
/// Where the settings let no app in, each answers 404
/// `identity.connected_apps_off`, where an identity provider keeps the
/// accounts, `identity.provider_managed`, and while the feature
/// `identity:ConnectedApps` is on for nobody, `feature.unavailable`.
pub fn oauth_router(use_cases: IdentityUseCases) -> Router {
    Router::new()
        .route(AUTHORIZE_PATH, get(page::page))
        .route(METADATA_PATH, get(metadata::metadata))
        .with_state(use_cases)
}

/// What the handlers share, each of which takes the part it needs.
#[derive(Clone)]
struct Shared {
    use_cases: IdentityUseCases,
    challenge: Challenge,
}

impl FromRef<Shared> for IdentityUseCases {
    fn from_ref(shared: &Shared) -> Self {
        shared.use_cases.clone()
    }
}

impl FromRef<Shared> for Challenge {
    fn from_ref(shared: &Shared) -> Self {
        shared.challenge.clone()
    }
}

/// Token responses must not be cached (RFC 6749, section 5.1).
fn tokens(status: StatusCode, session: Session) -> Response {
    (
        status,
        [(header::CACHE_CONTROL, "no-store")],
        Json(SessionDto::from(session)),
    )
        .into_response()
}

/// Creates an account and signs in.
///
/// Counts its attempts, and answers 429 `identity.too_many_attempts` with
/// `Retry-After` past its limit (ADR 0038).
#[utoipa::path(
    post,
    path = "/api/v1/auth/sign-up",
    tag = "identity",
    responses((status = CREATED, description = "The new session.", body = SessionDto, headers(("Cache-Control" = String, description = "`no-store`: the tokens must not be cached."))))
)]
async fn sign_up(
    State(use_cases): State<IdentityUseCases>,
    CurrentActor(actor): CurrentActor,
    Json(request): Json<SignUpRequest>,
) -> ApiResult<Response> {
    let session = use_cases
        .accounts()?
        .sign_up
        .execute(&actor, request.into())
        .await?;
    Ok(tokens(StatusCode::CREATED, session))
}

/// Starts a session.
///
/// Counts its attempts, and answers 429 `identity.too_many_attempts` with
/// `Retry-After` past its limit (ADR 0038).
#[utoipa::path(
    post,
    path = "/api/v1/auth/sign-in",
    tag = "identity",
    responses((status = OK, description = "The new session.", body = SessionDto, headers(("Cache-Control" = String, description = "`no-store`: the tokens must not be cached."))))
)]
async fn sign_in(
    State(use_cases): State<IdentityUseCases>,
    CurrentActor(actor): CurrentActor,
    Json(request): Json<SignInRequest>,
) -> ApiResult<Response> {
    let session = use_cases
        .accounts()?
        .sign_in
        .execute(&actor, request.into())
        .await?;
    Ok(tokens(StatusCode::OK, session))
}

/// Exchanges a refresh token for new tokens.
///
/// A refresh token works once: reused, it ends its session.
#[utoipa::path(
    post,
    path = "/api/v1/auth/refresh",
    tag = "identity",
    responses((status = OK, description = "The session, with new tokens.", body = SessionDto, headers(("Cache-Control" = String, description = "`no-store`: the tokens must not be cached."))))
)]
async fn refresh(
    State(use_cases): State<IdentityUseCases>,
    Json(request): Json<RefreshTokenRequest>,
) -> ApiResult<Response> {
    let session = use_cases
        .accounts()?
        .refresh_session
        .execute(&request.refresh_token)
        .await?;
    Ok(tokens(StatusCode::OK, session))
}

/// Ends the session.
///
/// Its access tokens included, on every instance that shares the list of
/// revoked tokens; ADR 0026 gives the exceptions.
#[utoipa::path(
    post,
    path = "/api/v1/auth/sign-out",
    tag = "identity",
    responses((status = NO_CONTENT, description = "Signed out."))
)]
async fn sign_out(
    State(use_cases): State<IdentityUseCases>,
    Json(request): Json<RefreshTokenRequest>,
) -> ApiResult<StatusCode> {
    use_cases
        .accounts()?
        .sign_out
        .execute(&request.refresh_token)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Ends every other session of the user.
///
/// Their access tokens included, as signing out does, and every app that
/// the user connected is disconnected. The session of the refresh token
/// goes on, and the token is not spent. It must be one that could be
/// exchanged for new tokens: reused, it ends its own session.
#[utoipa::path(
    post,
    path = "/api/v1/auth/sign-out-others",
    tag = "identity",
    responses((status = NO_CONTENT, description = "Signed out everywhere else."))
)]
async fn sign_out_others(
    State(use_cases): State<IdentityUseCases>,
    Json(request): Json<RefreshTokenRequest>,
) -> ApiResult<StatusCode> {
    use_cases
        .accounts()?
        .sign_out_other_sessions
        .execute(&request.refresh_token)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Confirms the email address.
///
/// With the token that the emailed link carries.
#[utoipa::path(
    post,
    path = "/api/v1/auth/verify-email",
    tag = "identity",
    responses((status = NO_CONTENT, description = "Confirmed."))
)]
async fn verify_email(
    State(use_cases): State<IdentityUseCases>,
    Json(request): Json<LinkTokenRequest>,
) -> ApiResult<StatusCode> {
    use_cases
        .accounts()?
        .verify_email
        .execute(&request.token)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Emails a new link to confirm the address.
///
/// To the signed-in user. Counts its attempts, and answers 429
/// `identity.too_many_attempts` with `Retry-After` past its limit.
#[utoipa::path(
    post,
    path = "/api/v1/auth/resend-verification",
    tag = "identity",
    responses((status = NO_CONTENT, description = "Sent, or nothing to confirm."))
)]
async fn resend_verification(
    State(use_cases): State<IdentityUseCases>,
    CurrentActor(actor): CurrentActor,
) -> ApiResult<StatusCode> {
    use_cases
        .accounts()?
        .resend_email_verification
        .execute(&actor)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Emails a link to reset the password.
///
/// Answers the same whether or not the address has an account. Counts its
/// attempts, and answers 429 `identity.too_many_attempts` with
/// `Retry-After` past its limit.
#[utoipa::path(
    post,
    path = "/api/v1/auth/request-password-reset",
    tag = "identity",
    responses((status = ACCEPTED, description = "A link is on its way, if the address has an account."))
)]
async fn request_password_reset(
    State(use_cases): State<IdentityUseCases>,
    CurrentActor(actor): CurrentActor,
    Json(request): Json<EmailRequest>,
) -> ApiResult<StatusCode> {
    use_cases
        .accounts()?
        .request_password_reset
        .execute(&actor, &request.email)
        .await?;
    Ok(StatusCode::ACCEPTED)
}

/// Sets a new password.
///
/// With the token that the emailed link carries. Every session of the user
/// ends, and every app that they connected is disconnected. A password that
/// is too short or easy to guess is 422 `identity.weak_password`, and the
/// link works on. Counts the passwords tried with a user's links, and
/// answers 429 `identity.too_many_attempts` with `Retry-After` past the
/// limit.
#[utoipa::path(
    post,
    path = "/api/v1/auth/reset-password",
    tag = "identity",
    responses((status = NO_CONTENT, description = "The password is set."))
)]
async fn reset_password(
    State(use_cases): State<IdentityUseCases>,
    Json(request): Json<ResetPasswordRequest>,
) -> ApiResult<StatusCode> {
    use_cases
        .accounts()?
        .reset_password
        .execute(request.into())
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Changes the caller's own password.
///
/// Given the current one: a wrong one is 422 `identity.wrong_password`, and
/// a new one that is the same is 422 `identity.same_password`.
/// Every session of the user ends, the caller's included, every app that
/// they connected is disconnected, and the answer is a new session to go on
/// with. Needs `identity:ChangePassword` on `urn:bento::users:user/<id>`,
/// which every user has on themselves unless an admin takes it away. Counts
/// its attempts, and answers 429 `identity.too_many_attempts` with
/// `Retry-After` past its limit.
#[utoipa::path(
    post,
    path = "/api/v1/auth/change-password",
    tag = "identity",
    responses((status = OK, description = "Changed: the new session.", body = SessionDto, headers(("Cache-Control" = String, description = "`no-store`: the tokens must not be cached."))))
)]
async fn change_password(
    State(use_cases): State<IdentityUseCases>,
    CurrentActor(actor): CurrentActor,
    asking: Option<Extension<SessionId>>,
    Json(request): Json<ChangePasswordRequest>,
) -> ApiResult<Response> {
    let asking = asking.map(|Extension(session)| session);
    let session = use_cases
        .accounts()?
        .change_password
        .execute(&actor, asking, request.into())
        .await?;
    Ok(tokens(StatusCode::OK, session))
}

#[derive(Debug, Deserialize, IntoParams)]
struct ListParams {
    /// How many service accounts a page holds.
    // As sent, so that any value out of range is `page.invalid_limit`.
    #[param(value_type = u32, required = false, minimum = 1, maximum = 100, default = 20)]
    limit: Option<String>,
    /// The `nextCursor` of the page before the one wanted.
    after: Option<String>,
    /// The `previousCursor` of the page after the one wanted.
    before: Option<String>,
}

/// A page of service accounts.
///
/// The newest first (`identity:ListServiceAccounts`, then
/// `identity:ListServiceAccounts` and `identity:GetServiceAccount` for each
/// account on the page: one refused refuses the page).
#[utoipa::path(
    get,
    path = "/api/v1/service-accounts",
    tag = "identity",
    params(ListParams),
    responses((status = OK, description = "A page of service accounts.", body = PageDto<ServiceAccountDto>))
)]
async fn list_service_accounts(
    State(use_cases): State<IdentityUseCases>,
    CurrentActor(actor): CurrentActor,
    Query(params): Query<ListParams>,
) -> ApiResult<Json<PageDto<ServiceAccountDto>>> {
    let page = PageRequest::new(
        params.limit.as_deref(),
        params.after.as_deref(),
        params.before.as_deref(),
    )?;
    let accounts = use_cases
        .service_accounts()?
        .list_service_accounts
        .execute(&actor, page)
        .await?;
    Ok(Json(PageDto::new(accounts)))
}

/// A page of the changes to service accounts and connected apps.
///
/// Who created and deleted service accounts, created and revoked their
/// secrets, and connected and disconnected apps, and when, the newest first
/// (`identity:ListChanges`).
#[utoipa::path(
    get,
    path = "/api/v1/identity/changes",
    tag = "identity",
    operation_id = "list_identity_changes",
    params(ChangeQuery),
    responses((status = OK, description = "A page of changes.", body = PageDto<ChangeDto>))
)]
async fn list_changes(
    State(use_cases): State<IdentityUseCases>,
    CurrentActor(actor): CurrentActor,
    Query(query): Query<ChangeQuery>,
) -> ApiResult<Json<PageDto<ChangeDto>>> {
    let changes = use_cases
        .service_accounts()?
        .list_changes
        .execute(&actor, &query.filter(), query.page()?)
        .await?;
    Ok(Json(PageDto::new(changes)))
}

/// Creates a service account.
///
/// `identity:CreateServiceAccount`.
#[utoipa::path(
    post,
    path = "/api/v1/service-accounts",
    tag = "identity",
    responses((status = CREATED, description = "The new service account.", body = ServiceAccountDto))
)]
async fn create_service_account(
    State(use_cases): State<IdentityUseCases>,
    CurrentActor(actor): CurrentActor,
    Json(request): Json<CreateServiceAccountRequest>,
) -> ApiResult<(StatusCode, Json<ServiceAccountDto>)> {
    let account = use_cases
        .service_accounts()?
        .create_service_account
        .execute(&actor, &request.name, &request.description)
        .await?;
    Ok((StatusCode::CREATED, Json(account.into())))
}

/// One service account.
///
/// `identity:GetServiceAccount`; a service account may read its own
/// through `IdentitySelfService`.
#[utoipa::path(
    get,
    path = "/api/v1/service-accounts/{id}",
    tag = "identity",
    params(("id" = Uuid, Path, description = "The service account's id.")),
    responses((status = OK, description = "The service account.", body = ServiceAccountDto))
)]
async fn get_service_account(
    State(use_cases): State<IdentityUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<ServiceAccountDto>> {
    let account = use_cases
        .service_accounts()?
        .get_service_account
        .execute(&actor, id)
        .await?;
    Ok(Json(account.into()))
}

/// Deletes a service account.
///
/// Its secrets and its grants too (`identity:DeleteServiceAccount`).
#[utoipa::path(
    delete,
    path = "/api/v1/service-accounts/{id}",
    tag = "identity",
    params(("id" = Uuid, Path, description = "The service account's id.")),
    responses((status = NO_CONTENT, description = "Deleted."))
)]
async fn delete_service_account(
    State(use_cases): State<IdentityUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    use_cases
        .service_accounts()?
        .delete_service_account
        .execute(&actor, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// A service account's client secrets that work.
///
/// Without the secrets themselves (`identity:ListClientSecrets`).
#[utoipa::path(
    get,
    path = "/api/v1/service-accounts/{id}/secrets",
    tag = "identity",
    params(("id" = Uuid, Path, description = "The service account's id.")),
    responses((status = OK, description = "Its secrets that work.", body = Vec<ClientSecretDto>))
)]
async fn list_client_secrets(
    State(use_cases): State<IdentityUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<ClientSecretDto>>> {
    let secrets = use_cases
        .service_accounts()?
        .list_client_secrets
        .execute(&actor, id)
        .await?;
    Ok(Json(
        secrets.into_iter().map(ClientSecretDto::from).collect(),
    ))
}

/// Creates a client secret.
///
/// Returned this once, and never again (`identity:CreateClientSecret`).
#[utoipa::path(
    post,
    path = "/api/v1/service-accounts/{id}/secrets",
    tag = "identity",
    params(("id" = Uuid, Path, description = "The service account's id.")),
    responses((status = CREATED, description = "The new secret.", body = NewClientSecretDto, headers(("Cache-Control" = String, description = "`no-store`: the secret must not be cached."))))
)]
async fn create_client_secret(
    State(use_cases): State<IdentityUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
    Json(request): Json<CreateClientSecretRequest>,
) -> ApiResult<Response> {
    let secret = use_cases
        .service_accounts()?
        .create_client_secret
        .execute(&actor, id, request.expires_in_days)
        .await?;
    // The response holds the secret: it must not be cached.
    Ok((
        StatusCode::CREATED,
        [(header::CACHE_CONTROL, "no-store")],
        Json(NewClientSecretDto::from(secret)),
    )
        .into_response())
}

/// Revokes a client secret.
///
/// `identity:RevokeClientSecret`.
#[utoipa::path(
    delete,
    path = "/api/v1/service-accounts/{id}/secrets/{secret}",
    tag = "identity",
    params(("id" = Uuid, Path, description = "The service account's id."), ("secret" = Uuid, Path, description = "The secret's id.")),
    responses((status = NO_CONTENT, description = "Revoked."))
)]
async fn revoke_client_secret(
    State(use_cases): State<IdentityUseCases>,
    CurrentActor(actor): CurrentActor,
    Path((id, secret)): Path<(Uuid, Uuid)>,
) -> ApiResult<StatusCode> {
    use_cases
        .service_accounts()?
        .revoke_client_secret
        .execute(&actor, id, secret)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, IntoParams)]
#[serde(rename_all = "camelCase")]
struct ListConnectedAppsParams {
    /// The user whose apps to list: the caller by default.
    user_id: Option<Uuid>,
    /// How many apps a page holds.
    // As sent, so that any value out of range is `page.invalid_limit`.
    #[param(value_type = u32, required = false, minimum = 1, maximum = 100, default = 20)]
    limit: Option<String>,
    /// The `nextCursor` of the page before the one wanted.
    after: Option<String>,
    /// The `previousCursor` of the page after the one wanted.
    before: Option<String>,
}

/// A page of the apps that a user let into their account.
///
/// Yours by default, the latest first: not those that were disconnected, or
/// that ended with your other sessions (`identity:ListConnectedApps`, and
/// again for each app on the page: one refused refuses the page).
#[utoipa::path(
    get,
    path = "/api/v1/auth/connected-apps",
    tag = "identity",
    params(ListConnectedAppsParams),
    responses((status = OK, description = "A page of connected apps.", body = PageDto<ConnectedAppDto>))
)]
async fn list_connected_apps(
    State(use_cases): State<IdentityUseCases>,
    CurrentActor(actor): CurrentActor,
    Query(params): Query<ListConnectedAppsParams>,
) -> ApiResult<Json<PageDto<ConnectedAppDto>>> {
    let page = PageRequest::new(
        params.limit.as_deref(),
        params.after.as_deref(),
        params.before.as_deref(),
    )?;
    let apps = use_cases
        .connected_apps()?
        .list_connected_apps
        .execute(&actor, params.user_id, page)
        .await?;
    Ok(Json(PageDto::new(apps)))
}

/// Disconnects an app from the account that it was let into.
///
/// Its next call is refused, and it gets no new token
/// (`identity:DisconnectApp`).
#[utoipa::path(
    delete,
    path = "/api/v1/auth/connected-apps/{id}",
    tag = "identity",
    params(("id" = Uuid, Path, description = "The connected app's id.")),
    responses((status = NO_CONTENT, description = "Disconnected."))
)]
async fn disconnect_app(
    State(use_cases): State<IdentityUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    use_cases
        .connected_apps()?
        .disconnect_app
        .execute(&actor, id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
