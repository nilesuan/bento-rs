use access_application::AccessUseCases;
use axum::{
    Router,
    extract::State,
    http::StatusCode,
    routing::{get, put},
};
use uuid::Uuid;
use web::{ApiResult, CurrentActor, Json, Path};

use crate::dto::{PolicyDto, PutPolicyRequest, PutRoleRequest, RoleDto};

/// The access REST routes, mounted by `server`. Each needs the action in
/// brackets, which the built-in `AdministratorAccess` policy allows admins.
///
/// - `GET    /api/v1/policies` every policy (`access:ListPolicies`)
/// - `GET    /api/v1/policies/{name}` one policy (`access:GetPolicy`)
/// - `PUT    /api/v1/policies/{name}` creates or replaces one (`access:PutPolicy`)
/// - `DELETE /api/v1/policies/{name}` deletes one that no role uses (`access:DeletePolicy`, 204)
/// - `GET    /api/v1/roles` every role and its policies (`access:ListRoles`)
/// - `PUT    /api/v1/roles/{role}` creates a role or changes its description (`access:PutRole`)
/// - `DELETE /api/v1/roles/{role}` deletes one (`access:DeleteRole`, 204)
/// - `PUT    /api/v1/roles/{role}/policies/{policy}` attaches a policy (`access:AttachRolePolicy`, 204)
/// - `DELETE /api/v1/roles/{role}/policies/{policy}` detaches it (`access:DetachRolePolicy`, 204)
/// - `GET    /api/v1/users/{id}/roles` the roles a user was given (`access:ListUserRoles`; everyone may list their own)
/// - `PUT    /api/v1/users/{id}/roles/{role}` gives a user a role (`access:AssignRole`, 204)
/// - `DELETE /api/v1/users/{id}/roles/{role}` takes it away (`access:RevokeRole`, 204)
pub fn router(use_cases: AccessUseCases) -> Router {
    Router::new()
        .route("/api/v1/policies", get(list_policies))
        .route(
            "/api/v1/policies/{name}",
            get(get_policy).put(put_policy).delete(delete_policy),
        )
        .route("/api/v1/roles", get(list_roles))
        .route("/api/v1/roles/{role}", put(put_role).delete(delete_role))
        .route(
            "/api/v1/roles/{role}/policies/{policy}",
            put(attach_role_policy).delete(detach_role_policy),
        )
        .route("/api/v1/users/{id}/roles", get(list_user_roles))
        .route(
            "/api/v1/users/{id}/roles/{role}",
            put(assign_role).delete(revoke_role),
        )
        .with_state(use_cases)
}

async fn list_policies(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
) -> ApiResult<Json<Vec<PolicyDto>>> {
    let policies = use_cases.list_policies.execute(&actor).await?;
    Ok(Json(policies.into_iter().map(PolicyDto::from).collect()))
}

async fn get_policy(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(name): Path<String>,
) -> ApiResult<Json<PolicyDto>> {
    let policy = use_cases.get_policy.execute(&actor, &name).await?;
    Ok(Json(policy.into()))
}

async fn put_policy(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(name): Path<String>,
    Json(request): Json<PutPolicyRequest>,
) -> ApiResult<Json<PolicyDto>> {
    let policy = use_cases
        .put_policy
        .execute(&actor, &name, request.into())
        .await?;
    Ok(Json(policy.into()))
}

async fn delete_policy(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(name): Path<String>,
) -> ApiResult<StatusCode> {
    use_cases.delete_policy.execute(&actor, &name).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_roles(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
) -> ApiResult<Json<Vec<RoleDto>>> {
    let roles = use_cases.list_roles.execute(&actor).await?;
    Ok(Json(roles.into_iter().map(RoleDto::from).collect()))
}

async fn put_role(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(role): Path<String>,
    Json(request): Json<PutRoleRequest>,
) -> ApiResult<Json<RoleDto>> {
    let role = use_cases
        .put_role
        .execute(&actor, &role, &request.description)
        .await?;
    Ok(Json(role.into()))
}

async fn delete_role(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(role): Path<String>,
) -> ApiResult<StatusCode> {
    use_cases.delete_role.execute(&actor, &role).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn attach_role_policy(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path((role, policy)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    use_cases
        .attach_role_policy
        .execute(&actor, &role, &policy)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn detach_role_policy(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path((role, policy)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    use_cases
        .detach_role_policy
        .execute(&actor, &role, &policy)
        .await?;
    Ok(StatusCode::NO_CONTENT)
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
