use access_domain::{Policy, Role};
use chrono::{DateTime, Utc};
use serde_json::Value;

/// A policy as use cases return it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyView {
    pub name: String,
    pub description: String,
    /// The document in canonical form: `Version` first, `Statement` an array.
    pub document: Value,
    pub built_in: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl From<&Policy> for PolicyView {
    fn from(policy: &Policy) -> Self {
        Self {
            name: policy.name().to_string(),
            description: policy.description().to_owned(),
            document: policy.document().to_value(),
            built_in: policy.is_built_in(),
            created_at: policy.created_at(),
            updated_at: policy.updated_at(),
        }
    }
}

/// A role as use cases return it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoleView {
    pub name: String,
    pub description: String,
    pub built_in: bool,
    /// The names of the policies attached to it.
    pub policies: Vec<String>,
}

impl From<&Role> for RoleView {
    fn from(role: &Role) -> Self {
        Self {
            name: role.name().to_string(),
            description: role.description().to_owned(),
            built_in: role.is_built_in(),
            policies: role.policies().iter().map(ToString::to_string).collect(),
        }
    }
}
