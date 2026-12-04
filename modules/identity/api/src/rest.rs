use axum::{
    Router,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use identity_application::{IdentityUseCases, Session};
use web::{ApiResult, CurrentActor, Json};

use crate::dto::{
    EmailRequest, LinkTokenRequest, RefreshTokenRequest, ResetPasswordRequest, SessionDto,
    SignInRequest, SignUpRequest,
};

/// The identity REST routes, mounted by `server`. None needs an access
/// token except `resend-verification`. When an identity provider keeps the
/// accounts, each answers 404 `identity.provider_managed`.
///
/// - `POST /api/v1/auth/sign-up` creates an account and signs in (201)
/// - `POST /api/v1/auth/sign-in` starts a session
/// - `POST /api/v1/auth/refresh` exchanges a refresh token for new tokens
/// - `POST /api/v1/auth/sign-out` ends the session (204)
/// - `POST /api/v1/auth/verify-email` confirms the email address (204)
/// - `POST /api/v1/auth/resend-verification` emails a new link (204)
/// - `POST /api/v1/auth/request-password-reset` emails a reset link (202)
/// - `POST /api/v1/auth/reset-password` sets a new password (204)
pub fn router(use_cases: IdentityUseCases) -> Router {
    Router::new()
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
    Json(request): Json<SignUpRequest>,
) -> ApiResult<Response> {
    let session = use_cases
        .accounts()?
        .sign_up
        .execute(request.into())
        .await?;
    Ok(tokens(StatusCode::CREATED, session))
}

async fn sign_in(
    State(use_cases): State<IdentityUseCases>,
    Json(request): Json<SignInRequest>,
) -> ApiResult<Response> {
    let session = use_cases
        .accounts()?
        .sign_in
        .execute(request.into())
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
    Json(request): Json<EmailRequest>,
) -> ApiResult<StatusCode> {
    use_cases
        .accounts()?
        .request_password_reset
        .execute(&request.email)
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
