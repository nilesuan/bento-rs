use access_application::AccessUseCases;
use axum::{Router, extract::State, http::StatusCode, routing::get};
use uuid::Uuid;
use web::{ApiResult, CurrentActor, Json, Path};

use crate::dto::RoleDto;

/// The access REST routes, mounted by `server`. Managing roles needs
/// `access.manage`.
///
/// - `GET    /api/v1/roles` every role and what it grants
/// - `GET    /api/v1/users/{id}/roles` the roles a user holds (your own, or anyone's with `access.manage`)
/// - `PUT    /api/v1/users/{id}/roles/{role}` gives a user a role (204)
/// - `DELETE /api/v1/users/{id}/roles/{role}` takes it away (204)
pub fn router(use_cases: AccessUseCases) -> Router {
    Router::new()
        .route("/api/v1/roles", get(list_roles))
        .route("/api/v1/users/{id}/roles", get(list_user_roles))
        .route(
            "/api/v1/users/{id}/roles/{role}",
            axum::routing::put(assign_role).delete(revoke_role),
        )
        .with_state(use_cases)
}

async fn list_roles(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
) -> ApiResult<Json<Vec<RoleDto>>> {
    let roles = use_cases.list_roles.execute(&actor).await?;
    Ok(Json(roles.into_iter().map(RoleDto::from).collect()))
}

async fn list_user_roles(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(user_id): Path<Uuid>,
) -> ApiResult<Json<Vec<RoleDto>>> {
    let roles = use_cases.list_user_roles.execute(&actor, user_id).await?;
    Ok(Json(roles.into_iter().map(RoleDto::from).collect()))
}

async fn assign_role(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path((user_id, role)): Path<(Uuid, String)>,
) -> ApiResult<StatusCode> {
    use_cases
        .assign_role
        .execute(&actor, user_id, &role)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke_role(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path((user_id, role)): Path<(Uuid, String)>,
) -> ApiResult<StatusCode> {
    use_cases
        .revoke_role
        .execute(&actor, user_id, &role)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
