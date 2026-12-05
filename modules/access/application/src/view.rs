use access_domain::{Group, Member, Policy, Role};
use chrono::{DateTime, Utc};
use serde_json::Value;
use uuid::Uuid;

/// A policy as use cases return it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyView {
    pub id: Uuid,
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
            id: policy.id().as_uuid(),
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
    pub id: Uuid,
    pub name: String,
    pub description: String,
    pub built_in: bool,
    /// The names of the policies attached to it.
    pub policies: Vec<String>,
}

impl From<&Role> for RoleView {
    fn from(role: &Role) -> Self {
        Self {
            id: role.id().as_uuid(),
            name: role.name().to_string(),
            description: role.description().to_owned(),
            built_in: role.is_built_in(),
            policies: role.policies().iter().map(ToString::to_string).collect(),
        }
    }
}

/// A group as use cases return it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupView {
    pub id: Uuid,
    pub name: String,
    pub description: String,
    /// The names of the roles given to it.
    pub roles: Vec<String>,
    /// The names of the policies attached to it.
    pub policies: Vec<String>,
}

impl From<&Group> for GroupView {
    fn from(group: &Group) -> Self {
        Self {
            id: group.id().as_uuid(),
            name: group.name().to_string(),
            description: group.description().to_owned(),
            roles: group.roles().iter().map(ToString::to_string).collect(),
            policies: group.policies().iter().map(ToString::to_string).collect(),
        }
    }
}

/// A member of a group: the id of a user or a service account, and when it
/// was added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemberView {
    pub id: Uuid,
    pub added_at: DateTime<Utc>,
}

impl From<Member> for MemberView {
    fn from(member: Member) -> Self {
        Self {
            id: member.principal_id,
            added_at: member.added_at,
        }
    }
}
