use axum::{Router, extract::State, http::StatusCode, routing::get};
use kernel::PageRequest;
use serde::Deserialize;
use users_application::UsersUseCases;
use uuid::Uuid;
use web::{ApiResult, Json, Path, Query};

use crate::dto::{RegisterUserRequest, UserDto};

/// The users REST routes, mounted by `server`.
///
/// - `POST /api/v1/users` registers a user (201)
/// - `GET  /api/v1/users?limit&offset` lists users, oldest first
/// - `GET  /api/v1/users/{id}` fetches one user
pub fn router(use_cases: UsersUseCases) -> Router {
    Router::new()
        .route("/api/v1/users", get(list_users).post(register_user))
        .route("/api/v1/users/{id}", get(get_user))
        .with_state(use_cases)
}

async fn register_user(
    State(use_cases): State<UsersUseCases>,
    Json(request): Json<RegisterUserRequest>,
) -> ApiResult<(StatusCode, Json<UserDto>)> {
    let user = use_cases.register_user.execute(request.into()).await?;
    Ok((StatusCode::CREATED, Json(user.into())))
}

async fn get_user(
    State(use_cases): State<UsersUseCases>,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<UserDto>> {
    let user = use_cases.get_user.execute(id).await?;
    Ok(Json(user.into()))
}

#[derive(Debug, Deserialize)]
struct ListUsersParams {
    limit: Option<u32>,
    offset: Option<u32>,
}

async fn list_users(
    State(use_cases): State<UsersUseCases>,
    Query(params): Query<ListUsersParams>,
) -> ApiResult<Json<Vec<UserDto>>> {
    let page = PageRequest::new(params.limit, params.offset)?;
    let users = use_cases.list_users.execute(page).await?;
    Ok(Json(users.into_iter().map(UserDto::from).collect()))
}
