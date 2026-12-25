use access_application::{AccessUseCases, Principal};
use axum::{extract::State, http::StatusCode};
use kernel::PageRequest;
use serde::Deserialize;
use utoipa::IntoParams;
use utoipa_axum::{router::OpenApiRouter, routes};
use uuid::Uuid;
use web::{ApiResult, ChangeDto, ChangeQuery, CurrentActor, Json, PageDto, Path, Query};

use crate::dto::{
    GroupDto, MemberDto, PolicyDto, PutGroupRequest, PutPolicyRequest, PutRoleRequest, RoleDto,
};

/// The access REST routes, mounted by `framework`. Each needs the action in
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
/// on `urn:bento::identity:service-account/<id>`, but giving and taking a
/// role, which need theirs on the role, `urn:bento::access:role/<role>`, for
/// a user and a service account alike.
///
/// Each route is registered with its entry in the OpenAPI document
/// (`routes!`), from its `#[utoipa::path]` (ADR 0078).
pub fn router(use_cases: AccessUseCases) -> OpenApiRouter {
    OpenApiRouter::default()
        .routes(routes!(list_policies))
        .routes(routes!(get_policy, put_policy, delete_policy))
        .routes(routes!(list_roles))
        .routes(routes!(put_role, delete_role))
        .routes(routes!(attach_role_policy, detach_role_policy))
        .routes(routes!(list_user_roles))
        .routes(routes!(assign_user_role, revoke_user_role))
        .routes(routes!(list_user_groups))
        .routes(routes!(list_user_policies))
        .routes(routes!(attach_user_policy, detach_user_policy))
        .routes(routes!(list_service_account_roles))
        .routes(routes!(
            assign_service_account_role,
            revoke_service_account_role
        ))
        .routes(routes!(list_service_account_groups))
        .routes(routes!(list_service_account_policies))
        .routes(routes!(
            attach_service_account_policy,
            detach_service_account_policy
        ))
        .routes(routes!(list_groups))
        .routes(routes!(put_group, delete_group))
        .routes(routes!(list_group_members))
        .routes(routes!(add_group_member, remove_group_member))
        .routes(routes!(assign_group_role, revoke_group_role))
        .routes(routes!(attach_group_policy, detach_group_policy))
        .routes(routes!(list_changes))
        .with_state(use_cases)
}

/// A page of the changes to who may do what.
///
/// Who changed policies, roles, groups and what principals hold, and
/// when, the newest first (`access:ListChanges`).
#[utoipa::path(
    get,
    path = "/api/v1/access/changes",
    tag = "access",
    operation_id = "list_access_changes",
    params(ChangeQuery),
    responses((status = OK, description = "A page of changes.", body = PageDto<ChangeDto>))
)]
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

/// Every policy.
///
/// `access:ListPolicies`, then `access:ListPolicies` and `access:GetPolicy`
/// for each policy: one refused refuses the list.
#[utoipa::path(
    get,
    path = "/api/v1/policies",
    tag = "access",
    responses((status = OK, description = "Every policy.", body = Vec<PolicyDto>))
)]
async fn list_policies(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
) -> ApiResult<Json<Vec<PolicyDto>>> {
    let policies = use_cases.list_policies.execute(&actor).await?;
    Ok(Json(policies.into_iter().map(PolicyDto::from).collect()))
}

/// One policy.
///
/// `access:GetPolicy`.
#[utoipa::path(
    get,
    path = "/api/v1/policies/{name}",
    tag = "access",
    params(("name" = String, Path, description = "The policy's name.")),
    responses((status = OK, description = "The policy.", body = PolicyDto))
)]
async fn get_policy(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(name): Path<String>,
) -> ApiResult<Json<PolicyDto>> {
    let policy = use_cases.get_policy.execute(&actor, &name).await?;
    Ok(Json(policy.into()))
}

/// Creates or replaces a policy.
///
/// Its document is checked against what the modules declare
/// (`access:PutPolicy`).
#[utoipa::path(
    put,
    path = "/api/v1/policies/{name}",
    tag = "access",
    params(("name" = String, Path, description = "The policy's name.")),
    responses((status = OK, description = "The policy.", body = PolicyDto))
)]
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

/// Deletes a policy.
///
/// Only one attached to no role, group or principal (`access:DeletePolicy`).
#[utoipa::path(
    delete,
    path = "/api/v1/policies/{name}",
    tag = "access",
    params(("name" = String, Path, description = "The policy's name.")),
    responses((status = NO_CONTENT, description = "Done."))
)]
async fn delete_policy(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(name): Path<String>,
) -> ApiResult<StatusCode> {
    use_cases.delete_policy.execute(&actor, &name).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Every role, and its policies.
///
/// `access:ListRoles`.
#[utoipa::path(
    get,
    path = "/api/v1/roles",
    tag = "access",
    responses((status = OK, description = "Every role.", body = Vec<RoleDto>))
)]
async fn list_roles(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
) -> ApiResult<Json<Vec<RoleDto>>> {
    let roles = use_cases.list_roles.execute(&actor).await?;
    Ok(Json(roles.into_iter().map(RoleDto::from).collect()))
}

/// Creates a role, or changes its description.
///
/// `access:PutRole`.
#[utoipa::path(
    put,
    path = "/api/v1/roles/{role}",
    tag = "access",
    params(("role" = String, Path, description = "The role's name.")),
    responses((status = OK, description = "The role.", body = RoleDto))
)]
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

/// Deletes a role.
///
/// `access:DeleteRole`.
#[utoipa::path(
    delete,
    path = "/api/v1/roles/{role}",
    tag = "access",
    params(("role" = String, Path, description = "The role's name.")),
    responses((status = NO_CONTENT, description = "Done."))
)]
async fn delete_role(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(role): Path<String>,
) -> ApiResult<StatusCode> {
    use_cases.delete_role.execute(&actor, &role).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Attaches a policy to a role.
///
/// `access:AttachRolePolicy`.
#[utoipa::path(
    put,
    path = "/api/v1/roles/{role}/policies/{policy}",
    tag = "access",
    params(("role" = String, Path, description = "The role's name."), ("policy" = String, Path, description = "The policy's name.")),
    responses((status = NO_CONTENT, description = "Done."))
)]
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

/// Detaches a policy from a role.
///
/// `access:DetachRolePolicy`.
#[utoipa::path(
    delete,
    path = "/api/v1/roles/{role}/policies/{policy}",
    tag = "access",
    params(("role" = String, Path, description = "The role's name."), ("policy" = String, Path, description = "The policy's name.")),
    responses((status = NO_CONTENT, description = "Done."))
)]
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

// The handlers of a principal's roles, groups and policies, for users and
// for service accounts: each path has its own handler, and so its own
// entry in the OpenAPI document, which delegates to the generic one.

/// The roles a user was given.
///
/// `access:ListUserRoles`; everyone may list their own.
#[utoipa::path(
    get,
    path = "/api/v1/users/{id}/roles",
    tag = "access",
    params(("id" = Uuid, Path, description = "The user's id.")),
    responses((status = OK, description = "Its roles.", body = Vec<RoleDto>))
)]
async fn list_user_roles(
    use_cases: State<AccessUseCases>,
    actor: CurrentActor,
    path: Path<Uuid>,
) -> ApiResult<Json<Vec<RoleDto>>> {
    list_roles_of::<User>(use_cases, actor, path).await
}

/// Gives a user a role.
///
/// `access:AssignRole`, on the role, `urn:bento::access:role/<role>`.
#[utoipa::path(
    put,
    path = "/api/v1/users/{id}/roles/{role}",
    tag = "access",
    params(("id" = Uuid, Path, description = "The user's id."), ("role" = String, Path, description = "The role's name.")),
    responses((status = NO_CONTENT, description = "Done."))
)]
async fn assign_user_role(
    use_cases: State<AccessUseCases>,
    actor: CurrentActor,
    path: Path<(Uuid, String)>,
) -> ApiResult<StatusCode> {
    assign_role::<User>(use_cases, actor, path).await
}

/// Takes a role away from a user.
///
/// `access:RevokeRole`, on the role, `urn:bento::access:role/<role>`.
#[utoipa::path(
    delete,
    path = "/api/v1/users/{id}/roles/{role}",
    tag = "access",
    params(("id" = Uuid, Path, description = "The user's id."), ("role" = String, Path, description = "The role's name.")),
    responses((status = NO_CONTENT, description = "Done."))
)]
async fn revoke_user_role(
    use_cases: State<AccessUseCases>,
    actor: CurrentActor,
    path: Path<(Uuid, String)>,
) -> ApiResult<StatusCode> {
    revoke_role::<User>(use_cases, actor, path).await
}

/// The groups a user is in.
///
/// `access:ListUserGroups`; everyone may list their own.
#[utoipa::path(
    get,
    path = "/api/v1/users/{id}/groups",
    tag = "access",
    params(("id" = Uuid, Path, description = "The user's id.")),
    responses((status = OK, description = "Its groups.", body = Vec<GroupDto>))
)]
async fn list_user_groups(
    use_cases: State<AccessUseCases>,
    actor: CurrentActor,
    path: Path<Uuid>,
) -> ApiResult<Json<Vec<GroupDto>>> {
    list_groups_of::<User>(use_cases, actor, path).await
}

/// The policies attached to a user.
///
/// `access:ListUserPolicies`; everyone may list their own.
#[utoipa::path(
    get,
    path = "/api/v1/users/{id}/policies",
    tag = "access",
    params(("id" = Uuid, Path, description = "The user's id.")),
    responses((status = OK, description = "Its policies.", body = Vec<PolicyDto>))
)]
async fn list_user_policies(
    use_cases: State<AccessUseCases>,
    actor: CurrentActor,
    path: Path<Uuid>,
) -> ApiResult<Json<Vec<PolicyDto>>> {
    list_policies_of::<User>(use_cases, actor, path).await
}

/// Attaches a policy to a user.
///
/// `access:AttachUserPolicy`.
#[utoipa::path(
    put,
    path = "/api/v1/users/{id}/policies/{policy}",
    tag = "access",
    params(("id" = Uuid, Path, description = "The user's id."), ("policy" = String, Path, description = "The policy's name.")),
    responses((status = NO_CONTENT, description = "Done."))
)]
async fn attach_user_policy(
    use_cases: State<AccessUseCases>,
    actor: CurrentActor,
    path: Path<(Uuid, String)>,
) -> ApiResult<StatusCode> {
    attach_policy_to::<User>(use_cases, actor, path).await
}

/// Detaches a policy from a user.
///
/// `access:DetachUserPolicy`.
#[utoipa::path(
    delete,
    path = "/api/v1/users/{id}/policies/{policy}",
    tag = "access",
    params(("id" = Uuid, Path, description = "The user's id."), ("policy" = String, Path, description = "The policy's name.")),
    responses((status = NO_CONTENT, description = "Done."))
)]
async fn detach_user_policy(
    use_cases: State<AccessUseCases>,
    actor: CurrentActor,
    path: Path<(Uuid, String)>,
) -> ApiResult<StatusCode> {
    detach_policy_from::<User>(use_cases, actor, path).await
}

/// The roles a service account was given.
///
/// `access:ListUserRoles`.
/// On `urn:bento::identity:service-account/<id>`.
#[utoipa::path(
    get,
    path = "/api/v1/service-accounts/{id}/roles",
    tag = "access",
    params(("id" = Uuid, Path, description = "The service account's id.")),
    responses((status = OK, description = "Its roles.", body = Vec<RoleDto>))
)]
async fn list_service_account_roles(
    use_cases: State<AccessUseCases>,
    actor: CurrentActor,
    path: Path<Uuid>,
) -> ApiResult<Json<Vec<RoleDto>>> {
    list_roles_of::<ServiceAccount>(use_cases, actor, path).await
}

/// Gives a service account a role.
///
/// `access:AssignRole`, on the role, `urn:bento::access:role/<role>`.
#[utoipa::path(
    put,
    path = "/api/v1/service-accounts/{id}/roles/{role}",
    tag = "access",
    params(("id" = Uuid, Path, description = "The service account's id."), ("role" = String, Path, description = "The role's name.")),
    responses((status = NO_CONTENT, description = "Done."))
)]
async fn assign_service_account_role(
    use_cases: State<AccessUseCases>,
    actor: CurrentActor,
    path: Path<(Uuid, String)>,
) -> ApiResult<StatusCode> {
    assign_role::<ServiceAccount>(use_cases, actor, path).await
}

/// Takes a role away from a service account.
///
/// `access:RevokeRole`, on the role, `urn:bento::access:role/<role>`.
#[utoipa::path(
    delete,
    path = "/api/v1/service-accounts/{id}/roles/{role}",
    tag = "access",
    params(("id" = Uuid, Path, description = "The service account's id."), ("role" = String, Path, description = "The role's name.")),
    responses((status = NO_CONTENT, description = "Done."))
)]
async fn revoke_service_account_role(
    use_cases: State<AccessUseCases>,
    actor: CurrentActor,
    path: Path<(Uuid, String)>,
) -> ApiResult<StatusCode> {
    revoke_role::<ServiceAccount>(use_cases, actor, path).await
}

/// The groups a service account is in.
///
/// `access:ListUserGroups`.
/// On `urn:bento::identity:service-account/<id>`.
#[utoipa::path(
    get,
    path = "/api/v1/service-accounts/{id}/groups",
    tag = "access",
    params(("id" = Uuid, Path, description = "The service account's id.")),
    responses((status = OK, description = "Its groups.", body = Vec<GroupDto>))
)]
async fn list_service_account_groups(
    use_cases: State<AccessUseCases>,
    actor: CurrentActor,
    path: Path<Uuid>,
) -> ApiResult<Json<Vec<GroupDto>>> {
    list_groups_of::<ServiceAccount>(use_cases, actor, path).await
}

/// The policies attached to a service account.
///
/// `access:ListUserPolicies`.
/// On `urn:bento::identity:service-account/<id>`.
#[utoipa::path(
    get,
    path = "/api/v1/service-accounts/{id}/policies",
    tag = "access",
    params(("id" = Uuid, Path, description = "The service account's id.")),
    responses((status = OK, description = "Its policies.", body = Vec<PolicyDto>))
)]
async fn list_service_account_policies(
    use_cases: State<AccessUseCases>,
    actor: CurrentActor,
    path: Path<Uuid>,
) -> ApiResult<Json<Vec<PolicyDto>>> {
    list_policies_of::<ServiceAccount>(use_cases, actor, path).await
}

/// Attaches a policy to a service account.
///
/// `access:AttachUserPolicy`.
/// On `urn:bento::identity:service-account/<id>`.
#[utoipa::path(
    put,
    path = "/api/v1/service-accounts/{id}/policies/{policy}",
    tag = "access",
    params(("id" = Uuid, Path, description = "The service account's id."), ("policy" = String, Path, description = "The policy's name.")),
    responses((status = NO_CONTENT, description = "Done."))
)]
async fn attach_service_account_policy(
    use_cases: State<AccessUseCases>,
    actor: CurrentActor,
    path: Path<(Uuid, String)>,
) -> ApiResult<StatusCode> {
    attach_policy_to::<ServiceAccount>(use_cases, actor, path).await
}

/// Detaches a policy from a service account.
///
/// `access:DetachUserPolicy`.
/// On `urn:bento::identity:service-account/<id>`.
#[utoipa::path(
    delete,
    path = "/api/v1/service-accounts/{id}/policies/{policy}",
    tag = "access",
    params(("id" = Uuid, Path, description = "The service account's id."), ("policy" = String, Path, description = "The policy's name.")),
    responses((status = NO_CONTENT, description = "Done."))
)]
async fn detach_service_account_policy(
    use_cases: State<AccessUseCases>,
    actor: CurrentActor,
    path: Path<(Uuid, String)>,
) -> ApiResult<StatusCode> {
    detach_policy_from::<ServiceAccount>(use_cases, actor, path).await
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

/// Every group, its roles and its policies.
///
/// `access:ListGroups`.
#[utoipa::path(
    get,
    path = "/api/v1/groups",
    tag = "access",
    responses((status = OK, description = "Every group.", body = Vec<GroupDto>))
)]
async fn list_groups(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
) -> ApiResult<Json<Vec<GroupDto>>> {
    let groups = use_cases.list_groups.execute(&actor).await?;
    Ok(Json(groups.into_iter().map(GroupDto::from).collect()))
}

/// Creates a group, or changes its description.
///
/// `access:PutGroup`.
#[utoipa::path(
    put,
    path = "/api/v1/groups/{group}",
    tag = "access",
    params(("group" = String, Path, description = "The group's name.")),
    responses((status = OK, description = "The group.", body = GroupDto))
)]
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

/// Deletes a group.
///
/// `access:DeleteGroup`.
#[utoipa::path(
    delete,
    path = "/api/v1/groups/{group}",
    tag = "access",
    params(("group" = String, Path, description = "The group's name.")),
    responses((status = NO_CONTENT, description = "Done."))
)]
async fn delete_group(
    State(use_cases): State<AccessUseCases>,
    CurrentActor(actor): CurrentActor,
    Path(group): Path<String>,
) -> ApiResult<StatusCode> {
    use_cases.delete_group.execute(&actor, &group).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Debug, Deserialize, IntoParams)]
struct ListMembersParams {
    /// How many members a page holds.
    // As sent, so that any value out of range is `page.invalid_limit`.
    #[param(value_type = u32, required = false, minimum = 1, maximum = 100, default = 20)]
    limit: Option<String>,
    /// The `nextCursor` of the page before the one wanted.
    after: Option<String>,
    /// The `previousCursor` of the page after the one wanted.
    before: Option<String>,
}

/// A page of a group's members.
///
/// The most recently added first (`access:ListGroupMembers`).
#[utoipa::path(
    get,
    path = "/api/v1/groups/{group}/members",
    tag = "access",
    params(("group" = String, Path, description = "The group's name."), ListMembersParams),
    responses((status = OK, description = "A page of members.", body = PageDto<MemberDto>))
)]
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

/// Adds a user or a service account to a group.
///
/// `access:AddGroupMember`.
#[utoipa::path(
    put,
    path = "/api/v1/groups/{group}/members/{id}",
    tag = "access",
    params(("group" = String, Path, description = "The group's name."), ("id" = Uuid, Path, description = "The user's or service account's id.")),
    responses((status = NO_CONTENT, description = "Done."))
)]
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

/// Removes a member from a group.
///
/// `access:RemoveGroupMember`.
#[utoipa::path(
    delete,
    path = "/api/v1/groups/{group}/members/{id}",
    tag = "access",
    params(("group" = String, Path, description = "The group's name."), ("id" = Uuid, Path, description = "The user's or service account's id.")),
    responses((status = NO_CONTENT, description = "Done."))
)]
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

/// Gives a group a role.
///
/// `access:AssignGroupRole`.
#[utoipa::path(
    put,
    path = "/api/v1/groups/{group}/roles/{role}",
    tag = "access",
    params(("group" = String, Path, description = "The group's name."), ("role" = String, Path, description = "The role's name.")),
    responses((status = NO_CONTENT, description = "Done."))
)]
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

/// Takes a role away from a group.
///
/// `access:RevokeGroupRole`.
#[utoipa::path(
    delete,
    path = "/api/v1/groups/{group}/roles/{role}",
    tag = "access",
    params(("group" = String, Path, description = "The group's name."), ("role" = String, Path, description = "The role's name.")),
    responses((status = NO_CONTENT, description = "Done."))
)]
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

/// Attaches a policy to a group.
///
/// `access:AttachGroupPolicy`.
#[utoipa::path(
    put,
    path = "/api/v1/groups/{group}/policies/{policy}",
    tag = "access",
    params(("group" = String, Path, description = "The group's name."), ("policy" = String, Path, description = "The policy's name.")),
    responses((status = NO_CONTENT, description = "Done."))
)]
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

/// Detaches a policy from a group.
///
/// `access:DetachGroupPolicy`.
#[utoipa::path(
    delete,
    path = "/api/v1/groups/{group}/policies/{policy}",
    tag = "access",
    params(("group" = String, Path, description = "The group's name."), ("policy" = String, Path, description = "The policy's name.")),
    responses((status = NO_CONTENT, description = "Done."))
)]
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
