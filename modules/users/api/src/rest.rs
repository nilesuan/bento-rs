use axum::{extract::State, http::StatusCode};
use kernel::PageRequest;
use serde::Deserialize;
use users_application::UsersUseCases;
use utoipa::IntoParams;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;
use web::{ApiResult, CurrentActor, Json, PageDto, Path, Query};

use crate::dto::UserDto;

/// The users REST routes, mounted by `framework`. People sign up through the
/// identity module (`POST /api/v1/auth/sign-up`).
///
/// - `GET /api/v1/users/me` the signed-in user
/// - `GET /api/v1/users/{id}` one user: yourself, or anyone a policy lets you read (`users:GetUser`)
/// - `GET /api/v1/users?limit&after&before` a page of users, newest first (`users:ListUsers`, then `users:ListUsers` and `users:GetUser` for each user on the page: one refused refuses the page)
/// - `DELETE /api/v1/users/{id}` deletes a user and erases their data in every module (`users:DeleteUser`, 204; admins only, by default)
///
/// Each route is registered with its entry in the OpenAPI document
/// (`routes!`), from its `#[utoipa::path]` (ADR 0078).
pub fn router(use_cases: UsersUseCases) -> OpenApiRouter {
    OpenApiRouter::default()
        .routes(routes!(list_users))
        .routes(routes!(get_me))
        .routes(routes!(get_user, delete_user))
        .with_state(use_cases)
}

/// The signed-in user.
///
/// A service account has no user: it gets a 403.
#[utoipa::path(
    get,
    path = "/api/v1/users/me",
    tag = "users",
    responses((status = OK, description = "The signed-in user.", body = UserDto))
)]
async fn get_me(
    State(use_cases): State<UsersUseCases>,
    CurrentActor(actor): CurrentActor,
) -> ApiResult<Json<UserDto>> {
    let id = actor.require_user()?;
    let user = use_cases.get_user.execute(&actor, id).await?;
    Ok(Json(user.into()))
}

/// One user.
///
/// Yourself, or anyone a policy lets you read (`users:GetUser`).
#[utoipa::path(
    get,
    path = "/api/v1/users/{id}",
    tag = "users",
    params(("id" = Uuid, Path, description = "The user's id.")),
    responses((status = OK, description = "The user.", body = UserDto))
)]
async fn get_user(
    State(use_cases): State<UsersUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<UserDto>> {
    let user = use_cases.get_user.execute(&actor, id).await?;
    Ok(Json(user.into()))
}

/// Deletes a user.
///
/// Erases their data in every module (`users:DeleteUser`; admins only, by
/// default).
#[utoipa::path(
    delete,
    path = "/api/v1/users/{id}",
    tag = "users",
    params(("id" = Uuid, Path, description = "The user's id.")),
    responses((status = NO_CONTENT, description = "Deleted."))
)]
async fn delete_user(
    State(use_cases): State<UsersUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<StatusCode> {
    use_cases.delete_user.execute(&actor, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, IntoParams)]
struct ListUsersParams {
    /// How many users a page holds.
    // As sent, so that any value out of range is `page.invalid_limit`.
    #[param(value_type = u32, required = false, minimum = 1, maximum = 100, default = 20)]
    limit: Option<String>,
    /// The `nextCursor` of the page before the one wanted.
    after: Option<String>,
    /// The `previousCursor` of the page after the one wanted.
    before: Option<String>,
}

/// A page of users.
///
/// The newest first (`users:ListUsers`, then `users:ListUsers` and
/// `users:GetUser` for each user on the page: one refused refuses the page).
#[utoipa::path(
    get,
    path = "/api/v1/users",
    tag = "users",
    params(ListUsersParams),
    responses((status = OK, description = "A page of users.", body = PageDto<UserDto>))
)]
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
