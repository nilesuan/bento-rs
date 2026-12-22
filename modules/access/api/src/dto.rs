//! The wire types, shared by REST and GraphQL so the two APIs stay identical.

use access_application::{GroupView, MemberView, PolicyView, PutPolicyInput, RoleView};
use async_graphql::{InputObject, Json as JsonScalar, SimpleObject};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;
use uuid::Uuid;
use web::DateTime;

/// A policy: statements that allow or deny actions on resources, in the
/// grammar of AWS IAM. It applies to the roles, groups and users it is
/// attached to.
#[derive(Debug, Clone, Serialize, SimpleObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "Policy")]
pub struct PolicyDto {
    /// Never changes. Routes and policies name the policy, not its id.
    pub id: Uuid,
    pub name: String,
    pub description: String,
    /// The policy document, in canonical form: `Version` first, then
    /// `Statement` as an array.
    #[schema(value_type = Object)]
    pub document: JsonScalar<Value>,
    /// Ships with the code: it changes with the code, and cannot be changed
    /// or deleted through the API.
    pub built_in: bool,
    pub created_at: DateTime,
    pub updated_at: DateTime,
}

impl From<PolicyView> for PolicyDto {
    fn from(policy: PolicyView) -> Self {
        Self {
            id: policy.id,
            name: policy.name,
            description: policy.description,
            document: JsonScalar(policy.document),
            built_in: policy.built_in,
            created_at: policy.created_at.into(),
            updated_at: policy.updated_at.into(),
        }
    }
}

/// A role: who the policies attached to it apply to. Every signed-in user
/// holds `authenticated`, and every anonymous caller `anonymous`.
#[derive(Debug, Clone, Serialize, SimpleObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "Role")]
pub struct RoleDto {
    /// Never changes. Routes and policies name the role, not its id.
    pub id: Uuid,
    pub name: String,
    pub description: String,
    /// Ships with the code, and cannot be changed or deleted; its policies
    /// can be attached and detached.
    pub built_in: bool,
    /// The names of the policies attached to it.
    pub policies: Vec<String>,
}

impl From<RoleView> for RoleDto {
    fn from(role: RoleView) -> Self {
        Self {
            id: role.id,
            name: role.name,
            description: role.description,
            built_in: role.built_in,
            policies: role.policies,
        }
    }
}

/// Body of `PUT /api/v1/policies/{name}`, input of the `putPolicy`
/// mutation.
#[derive(Debug, Clone, Deserialize, InputObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "PutPolicyInput")]
pub struct PutPolicyRequest {
    /// What the policy is for.
    #[serde(default)]
    #[graphql(default)]
    pub description: String,
    /// The policy document, in the IAM grammar: `{ "Statement": [{ "Effect":
    /// "Allow", "Action": "orders:GetOrder", "Resource": "urn:bento::orders:order/*" }] }`.
    #[schema(value_type = Object)]
    pub document: JsonScalar<Value>,
}

impl From<PutPolicyRequest> for PutPolicyInput {
    fn from(request: PutPolicyRequest) -> Self {
        Self {
            description: request.description,
            document: request.document.0,
        }
    }
}

/// Body of `PUT /api/v1/roles/{role}`, input of the `putRole` mutation.
#[derive(Debug, Clone, Deserialize, InputObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "PutRoleInput")]
pub struct PutRoleRequest {
    /// What the role is for.
    #[serde(default)]
    #[graphql(default)]
    pub description: String,
}

/// A group of users. Its members hold the roles given to it, and the
/// policies attached to it apply to them.
#[derive(Debug, Clone, Serialize, SimpleObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "Group")]
pub struct GroupDto {
    /// Never changes. Routes and policies name the group, not its id.
    pub id: Uuid,
    pub name: String,
    pub description: String,
    /// The names of the roles given to it.
    pub roles: Vec<String>,
    /// The names of the policies attached to it.
    pub policies: Vec<String>,
}

impl From<GroupView> for GroupDto {
    fn from(group: GroupView) -> Self {
        Self {
            id: group.id,
            name: group.name,
            description: group.description,
            roles: group.roles,
            policies: group.policies,
        }
    }
}

/// A member of a group.
#[derive(Debug, Clone, Serialize, SimpleObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "GroupMember")]
pub struct MemberDto {
    /// The id of the user or service account.
    pub id: Uuid,
    /// When it was added to the group.
    pub added_at: DateTime,
}

impl From<MemberView> for MemberDto {
    fn from(member: MemberView) -> Self {
        Self {
            id: member.id,
            added_at: member.added_at.into(),
        }
    }
}

/// Body of `PUT /api/v1/groups/{group}`, input of the `putGroup` mutation.
#[derive(Debug, Clone, Deserialize, InputObject, ToSchema)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "PutGroupInput")]
pub struct PutGroupRequest {
    /// What the group is for.
    #[serde(default)]
    #[graphql(default)]
    pub description: String,
}
