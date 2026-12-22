use access_application::{AccessUseCases, Principal};
use axum::{
    Router,
    extract::State,
    http::StatusCode,
    routing::{get, put},
};
use kernel::PageRequest;
use serde::Deserialize;
use uuid::Uuid;
use web::{ApiResult, ChangeDto, ChangeQuery, CurrentActor, Json, PageDto, Path, Query};

use crate::dto::{
    GroupDto, MemberDto, PolicyDto, PutGroupRequest, PutPolicyRequest, PutRoleRequest, RoleDto,
};

/// The access REST routes, mounted by `server`. Each needs the action in
/// brackets, which the built-in `AdministratorAccess` policy allows admins.
///
/// - `GET    /api/v1/policies` every policy (`access:ListPolicies`, then `access:ListPolicies` and `access:GetPolicy` for each policy: one refused refuses the list)
/// - `GET    /api/v1/policies/{name}` one policy (`access:GetPolicy`)
/// - `PUT    /api/v1/policies/{name}` creates or replaces one (`access:PutPolicy`)
/// - `DELETE /api/v1/policies/{name}` deletes one attached to no role, group or user (`access:DeletePolicy`, 204)
/// - `GET    /api/v1/roles` every role and its policies (`access:ListRoles`)
/// - `PUT    /api/v1/roles/{role}` creates a role or changes its description (`access:PutRole`)
/// - `DELETE /api/v1/roles/{role}` deletes one (`access:DeleteRole`, 204)
/// - `PUT    /api/v1/roles/{role}/policies/{policy}` attaches a policy (`access:AttachRolePolicy`, 204)
/// - `DELETE /api/v1/roles/{role}/policies/{policy}` detaches it (`access:DetachRolePolicy`, 204)
/// - `GET    /api/v1/users/{id}/roles` the roles a user was given (`access:ListUserRoles`; everyone may list their own)
/// - `PUT    /api/v1/users/{id}/roles/{role}` gives a user a role (`access:AssignRole`, 204)
/// - `DELETE /api/v1/users/{id}/roles/{role}` takes it away (`access:RevokeRole`, 204)
/// - `GET    /api/v1/users/{id}/groups` the groups a user is in (`access:ListUserGroups`; everyone may list their own)
/// - `GET    /api/v1/users/{id}/policies` the policies attached to a user (`access:ListUserPolicies`; everyone may list their own)
/// - `PUT    /api/v1/users/{id}/policies/{policy}` attaches one (`access:AttachUserPolicy`, 204)
/// - `DELETE /api/v1/users/{id}/policies/{policy}` detaches it (`access:DetachUserPolicy`, 204)
/// - `GET    /api/v1/groups` every group, its roles and policies (`access:ListGroups`)
/// - `PUT    /api/v1/groups/{group}` creates a group or changes its description (`access:PutGroup`)
/// - `DELETE /api/v1/groups/{group}` deletes one (`access:DeleteGroup`, 204)
/// - `GET    /api/v1/groups/{group}/members?limit&after&before` its members, the most recently added first (`access:ListGroupMembers`)
/// - `PUT    /api/v1/groups/{group}/members/{id}` adds a user or a service account (`access:AddGroupMember`, 204)
/// - `DELETE /api/v1/groups/{group}/members/{id}` removes it (`access:RemoveGroupMember`, 204)
/// - `PUT    /api/v1/groups/{group}/roles/{role}` gives the group a role (`access:AssignGroupRole`, 204)
/// - `DELETE /api/v1/groups/{group}/roles/{role}` takes it away (`access:RevokeGroupRole`, 204)
/// - `PUT    /api/v1/groups/{group}/policies/{policy}` attaches a policy (`access:AttachGroupPolicy`, 204)
/// - `DELETE /api/v1/groups/{group}/policies/{policy}` detaches it (`access:DetachGroupPolicy`, 204)
/// - `GET    /api/v1/access/changes?actor&principal&resource&limit&after&before` who changed
///   policies, roles, groups and what principals hold, and when, the newest first (`access:ListChanges`)
///
/// A service account's roles, groups and policies have the same routes as a
/// user's, under `/api/v1/service-accounts/{id}`, and need the same actions
/// on `urn:bento::identity:service-account/<id>`.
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
        .merge(principal_routes::<User>("/api/v1/users"))
        .merge(principal_routes::<ServiceAccount>(
            "/api/v1/service-accounts",
        ))
        .route("/api/v1/groups", get(list_groups))
        .route(
            "/api/v1/groups/{group}",
            put(put_group).delete(delete_group),
        )
        .route("/api/v1/groups/{group}/members", get(list_group_members))
        .route(
            "/api/v1/groups/{group}/members/{id}",
            put(add_group_member).delete(remove_group_member),
        )
        .route(
            "/api/v1/groups/{group}/roles/{role}",
            put(assign_group_role).delete(revoke_group_role),
        )
        .route(
            "/api/v1/groups/{group}/policies/{policy}",
            put(attach_group_policy).delete(detach_group_policy),
        )
        .route("/api/v1/access/changes", get(list_changes))
        .with_state(use_cases)
}

async fn list_changes(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Query(query): Query<ChangeQuery>,
) -> ApiResult<Json<PageDto<ChangeDto>>> {
    let changes = use_cases
        .list_changes
        .execute(&actor, &query.filter(), query.page()?)
        .await?;
    Ok(Json(PageDto::new(changes)))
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

/// What the `{id}` of a route names: a user or a service account.
trait Holder: 'static {
    fn principal(id: Uuid) -> Principal;
}

struct User;
struct ServiceAccount;

impl Holder for User {
    fn principal(id: Uuid) -> Principal {
        Principal::User(id)
    }
}

impl Holder for ServiceAccount {
    fn principal(id: Uuid) -> Principal {
        Principal::ServiceAccount(id)
    }
}

/// The routes of the roles, groups and policies of the principals under
/// `prefix`, which `H` names.
fn principal_routes<H: Holder>(prefix: &str) -> Router<AccessUseCases> {
    Router::new()
        .route(&format!("{prefix}/{{id}}/roles"), get(list_roles_of::<H>))
        .route(
            &format!("{prefix}/{{id}}/roles/{{role}}"),
            put(assign_role::<H>).delete(revoke_role::<H>),
        )
        .route(&format!("{prefix}/{{id}}/groups"), get(list_groups_of::<H>))
        .route(
            &format!("{prefix}/{{id}}/policies"),
            get(list_policies_of::<H>),
        )
        .route(
            &format!("{prefix}/{{id}}/policies/{{policy}}"),
            put(attach_policy_to::<H>).delete(detach_policy_from::<H>),
        )
}

async fn list_roles_of<H: Holder>(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<RoleDto>>> {
    let roles = use_cases
        .list_user_roles
        .execute(&actor, H::principal(id))
        .await?;
    Ok(Json(roles.into_iter().map(RoleDto::from).collect()))
}

async fn assign_role<H: Holder>(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path((id, role)): Path<(Uuid, String)>,
) -> ApiResult<StatusCode> {
    use_cases
        .assign_role
        .execute(&actor, H::principal(id), &role)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke_role<H: Holder>(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path((id, role)): Path<(Uuid, String)>,
) -> ApiResult<StatusCode> {
    use_cases
        .revoke_role
        .execute(&actor, H::principal(id), &role)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_groups_of<H: Holder>(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<GroupDto>>> {
    let groups = use_cases
        .list_user_groups
        .execute(&actor, H::principal(id))
        .await?;
    Ok(Json(groups.into_iter().map(GroupDto::from).collect()))
}

async fn list_policies_of<H: Holder>(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Vec<PolicyDto>>> {
    let policies = use_cases
        .list_user_policies
        .execute(&actor, H::principal(id))
        .await?;
    Ok(Json(policies.into_iter().map(PolicyDto::from).collect()))
}

async fn attach_policy_to<H: Holder>(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path((id, policy)): Path<(Uuid, String)>,
) -> ApiResult<StatusCode> {
    use_cases
        .attach_user_policy
        .execute(&actor, H::principal(id), &policy)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn detach_policy_from<H: Holder>(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path((id, policy)): Path<(Uuid, String)>,
) -> ApiResult<StatusCode> {
    use_cases
        .detach_user_policy
        .execute(&actor, H::principal(id), &policy)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_groups(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
) -> ApiResult<Json<Vec<GroupDto>>> {
    let groups = use_cases.list_groups.execute(&actor).await?;
    Ok(Json(groups.into_iter().map(GroupDto::from).collect()))
}

async fn put_group(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(group): Path<String>,
    Json(request): Json<PutGroupRequest>,
) -> ApiResult<Json<GroupDto>> {
    let group = use_cases
        .put_group
        .execute(&actor, &group, &request.description)
        .await?;
    Ok(Json(group.into()))
}

async fn delete_group(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(group): Path<String>,
) -> ApiResult<StatusCode> {
    use_cases.delete_group.execute(&actor, &group).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize)]
struct ListMembersParams {
    /// As sent, so that any value out of range is `page.invalid_limit`.
    limit: Option<String>,
    after: Option<String>,
    before: Option<String>,
}

async fn list_group_members(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(group): Path<String>,
    Query(params): Query<ListMembersParams>,
) -> ApiResult<Json<PageDto<MemberDto>>> {
    let page = PageRequest::new(
        params.limit.as_deref(),
        params.after.as_deref(),
        params.before.as_deref(),
    )?;
    let members = use_cases
        .list_group_members
        .execute(&actor, &group, page)
        .await?;
    Ok(Json(PageDto::new(members)))
}

async fn add_group_member(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path((group, member_id)): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
    use_cases
        .add_group_member
        .execute(&actor, &group, member_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn remove_group_member(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path((group, member_id)): Path<(String, Uuid)>,
) -> ApiResult<StatusCode> {
    use_cases
        .remove_group_member
        .execute(&actor, &group, member_id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn assign_group_role(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path((group, role)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    use_cases
        .assign_group_role
        .execute(&actor, &group, &role)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke_group_role(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path((group, role)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    use_cases
        .revoke_group_role
        .execute(&actor, &group, &role)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn attach_group_policy(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path((group, policy)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    use_cases
        .attach_group_policy
        .execute(&actor, &group, &policy)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn detach_group_policy(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path((group, policy)): Path<(String, String)>,
) -> ApiResult<StatusCode> {
    use_cases
        .detach_group_policy
        .execute(&actor, &group, &policy)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
