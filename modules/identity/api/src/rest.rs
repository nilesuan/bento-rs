use axum::{
    Router,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
};
use identity_application::{IdentityUseCases, Session};
use kernel::PageRequest;
use serde::Deserialize;
use uuid::Uuid;
use web::{ApiResult, ChangeDto, ChangeQuery, CurrentActor, Json, PageDto, Path, Query};

use crate::{
    dto::{
        ClientSecretDto, CreateClientSecretRequest, CreateServiceAccountRequest, EmailRequest,
        LinkTokenRequest, NewClientSecretDto, RefreshTokenRequest, ResetPasswordRequest,
        ServiceAccountDto, SessionDto, SignInRequest, SignUpRequest,
    },
    oauth,
};

/// The identity REST routes, mounted by `server`. When an identity provider
/// keeps the accounts, each answers 404 `identity.provider_managed`.
///
/// None of the account flows needs an access token, except
/// `resend-verification`. Sign-up, sign-in, `resend-verification` and
/// `request-password-reset` count their attempts, and answer 429
/// `identity.too_many_attempts` with `Retry-After` past their limits; the
/// others take a token that cannot be guessed, and are not limited
/// (ADR 0038):
///
/// - `POST /api/v1/auth/sign-up` creates an account and signs in (201)
/// - `POST /api/v1/auth/sign-in` starts a session
/// - `POST /api/v1/auth/refresh` exchanges a refresh token for new tokens
/// - `POST /api/v1/auth/sign-out` ends the session, access tokens
///   included, on every instance that shares the list of revoked tokens;
///   ADR 0026 gives the exceptions (204)
/// - `POST /api/v1/auth/verify-email` confirms the email address (204)
/// - `POST /api/v1/auth/resend-verification` emails a new link (204)
/// - `POST /api/v1/auth/request-password-reset` emails a reset link (202)
/// - `POST /api/v1/auth/reset-password` sets a new password (204)
///
/// A service account exchanges a client secret for an access token, in
/// OAuth 2.0's format rather than this API's (see `oauth`). It counts its
/// attempts too, per address, and past its limit answers 429 with
/// `Retry-After` and OAuth's `{"error": "temporarily_unavailable"}`, not
/// `identity.too_many_attempts`:
///
/// - `POST /api/v1/auth/token` the client credentials grant, form-encoded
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
///   and deleted service accounts, and created and revoked their secrets, and when, the newest
///   first (`identity:ListChanges`)
pub fn router(use_cases: IdentityUseCases) -> Router {
    Router::new()
        .route("/api/v1/auth/token", post(oauth::token))
        .route(
            "/api/v1/service-accounts",
            get(list_service_accounts).post(create_service_account),
        )
        .route(
            "/api/v1/service-accounts/{id}",
            get(get_service_account).delete(delete_service_account),
        )
        .route(
            "/api/v1/service-accounts/{id}/secrets",
            get(list_client_secrets).post(create_client_secret),
        )
        .route(
            "/api/v1/service-accounts/{id}/secrets/{secret}",
            delete(revoke_client_secret),
        )
        .route("/api/v1/identity/changes", get(list_changes))
        .route("/api/v1/auth/sign-up", post(sign_up))
        .route("/api/v1/auth/sign-in", post(sign_in))
        .route("/api/v1/auth/refresh", post(refresh))
        .route("/api/v1/auth/sign-out", post(sign_out))
        .route("/api/v1/auth/verify-email", post(verify_email))
        .route(
            "/api/v1/auth/resend-verification",
            post(resend_verification),
        )
        .route(
            "/api/v1/auth/request-password-reset",
            post(request_password_reset),
        )
        .route("/api/v1/auth/reset-password", post(reset_password))
        .with_state(use_cases)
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

#[derive(Debug, Deserialize)]
struct ListParams {
    /// As sent, so that any value out of range is `page.invalid_limit`.
    limit: Option<String>,
    after: Option<String>,
    before: Option<String>,
}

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
