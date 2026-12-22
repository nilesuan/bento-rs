use axum::{Router, extract::State, http::StatusCode, routing::get};
use kernel::PageRequest;
use serde::Deserialize;
use users_application::UsersUseCases;
use uuid::Uuid;
use web::{ApiResult, CurrentActor, Json, PageDto, Path, Query};

use crate::dto::UserDto;

/// The users REST routes, mounted by `server`. People sign up through the
/// identity module (`POST /api/v1/auth/sign-up`).
///
/// - `GET /api/v1/users/me` the signed-in user
/// - `GET /api/v1/users/{id}` one user: yourself, or anyone a policy lets you read (`users:GetUser`)
/// - `GET /api/v1/users?limit&after&before` a page of users, newest first (`users:ListUsers`, then `users:ListUsers` and `users:GetUser` for each user on the page: one refused refuses the page)
/// - `DELETE /api/v1/users/{id}` deletes a user and erases their data in every module (`users:DeleteUser`, 204; admins only, by default)
pub fn router(use_cases: UsersUseCases) -> Router {
    Router::new()
        .route("/api/v1/users", get(list_users))
        .route("/api/v1/users/me", get(get_me))
        .route("/api/v1/users/{id}", get(get_user).delete(delete_user))
        .with_state(use_cases)
}

async fn get_me(
    State(use_cases): State<UsersUseCases>,
    CurrentActor(actor): CurrentActor,
) -> ApiResult<Json<UserDto>> {
    let id = actor.require_user()?;
    let user = use_cases.get_user.execute(&actor, id).await?;
    Ok(Json(user.into()))
}

async fn get_user(
    State(use_cases): State<UsersUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<UserDto>> {
    let user = use_cases.get_user.execute(&actor, id).await?;
    Ok(Json(user.into()))
}

async fn delete_user(
    State(use_cases): State<UsersUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    use_cases.delete_user.execute(&actor, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct ListUsersParams {
    /// As sent, so that any value out of range is `page.invalid_limit`.
    limit: Option<String>,
    after: Option<String>,
    before: Option<String>,
}

async fn list_users(
    State(use_cases): State<UsersUseCases>,
    CurrentActor(actor): CurrentActor,
    Query(params): Query<ListUsersParams>,
) -> ApiResult<Json<PageDto<UserDto>>> {
    let page = PageRequest::new(
        params.limit.as_deref(),
        params.after.as_deref(),
        params.before.as_deref(),
    )?;
    let users = use_cases.list_users.execute(&actor, page).await?;
    Ok(Json(PageDto::new(users)))
}
