//! The wire types, shared by REST and GraphQL so the two APIs stay identical.

use access_application::{PolicyView, PutPolicyInput, RoleView};
use async_graphql::{InputObject, Json as JsonScalar, SimpleObject};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A policy: statements that allow or deny actions on resources, in the
/// grammar of AWS IAM. It applies to the roles it is attached to.
#[derive(Debug, Clone, Serialize, SimpleObject)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "Policy")]
pub struct PolicyDto {
    pub name: String,
    pub description: String,
    /// The policy document, in canonical form: `Version` first, then
    /// `Statement` as an array.
    pub document: JsonScalar<Value>,
    /// Ships with the code: it changes with the code, and cannot be changed
    /// or deleted through the API.
    pub built_in: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<PolicyView> for PolicyDto {
    fn from(policy: PolicyView) -> Self {
        Self {
            name: policy.name,
            description: policy.description,
            document: JsonScalar(policy.document),
            built_in: policy.built_in,
            created_at: policy.created_at,
            updated_at: policy.updated_at,
        }
    }
}

/// A role: who the policies attached to it apply to. Every signed-in user
/// holds `authenticated`, and every anonymous caller `anonymous`.
#[derive(Debug, Clone, Serialize, SimpleObject)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "Role")]
pub struct RoleDto {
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
            name: role.name,
            description: role.description,
            built_in: role.built_in,
            policies: role.policies,
        }
    }
}

/// Body of `PUT /api/v1/policies/{name}`, input of the `putPolicy`
/// mutation.
#[derive(Debug, Clone, Deserialize, InputObject)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "PutPolicyInput")]
pub struct PutPolicyRequest {
    /// What the policy is for.
    #[serde(default)]
    #[graphql(default)]
    pub description: String,
    /// The policy document, in the IAM grammar: `{ "Statement": [{ "Effect":
    /// "Allow", "Action": "orders:GetOrder", "Resource": "orders:order/*" }] }`.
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
#[derive(Debug, Clone, Deserialize, InputObject)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "PutRoleInput")]
pub struct PutRoleRequest {
    /// What the role is for.
    #[serde(default)]
    #[graphql(default)]
    pub description: String,
}
