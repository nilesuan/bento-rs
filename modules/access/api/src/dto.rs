//! The wire types, shared by REST and GraphQL so the two APIs stay identical.

use access_application::RoleView;
use async_graphql::SimpleObject;
use serde::Serialize;

/// A role: a named set of grants.
#[derive(Debug, Clone, Serialize, SimpleObject)]
#[serde(rename_all = "camelCase")]
#[graphql(name = "Role")]
pub struct RoleDto {
    pub name: String,
    pub description: String,
    /// Permission names (`users.list`) or wildcards (`orders.*`, `*`).
    pub grants: Vec<String>,
}

impl From<RoleView> for RoleDto {
    fn from(role: RoleView) -> Self {
        Self {
            name: role.name,
            description: role.description,
            grants: role.grants,
        }
    }
}
