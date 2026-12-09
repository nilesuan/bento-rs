use std::fmt;

use chrono::{DateTime, Utc};
use uuid::Uuid;

use crate::{AccessError, GroupId, PolicyName, RoleName, policy::check_description};

/// A group's name: lower-case letters, digits and underscores, starting with
/// a letter, at most 63 characters, as a role's. Matches the check in the
/// migration.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct GroupName(String);

impl GroupName {
    pub fn parse(raw: &str) -> Result<Self, AccessError> {
        let valid = raw.len() <= 63
            && raw.starts_with(|c: char| c.is_ascii_lowercase())
            && raw
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if valid {
            Ok(Self(raw.to_owned()))
        } else {
            Err(AccessError::InvalidGroupName)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for GroupName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A group of principals, such as users. Its members hold the roles given
/// to it, and the policies attached to it apply to them, besides their own.
///
/// Admins make groups; none ships with the code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    id: GroupId,
    name: GroupName,
    description: String,
    roles: Vec<RoleName>,
    policies: Vec<PolicyName>,
}

impl Group {
    /// A new group, with no members, roles or policies yet.
    pub fn create(name: GroupName, description: &str) -> Result<Self, AccessError> {
        check_description(description)?;
        Ok(Self {
            id: GroupId::generate(),
            name,
            description: description.to_owned(),
            roles: Vec::new(),
            policies: Vec::new(),
        })
    }

    /// Rebuilds a group from storage. For repository adapters only.
    pub fn restore(
        id: GroupId,
        name: GroupName,
        description: String,
        mut roles: Vec<RoleName>,
        mut policies: Vec<PolicyName>,
    ) -> Self {
        roles.sort();
        roles.dedup();
        policies.sort();
        policies.dedup();
        Self {
            id,
            name,
            description,
            roles,
            policies,
        }
    }

    pub fn describe(&mut self, description: &str) -> Result<(), AccessError> {
        check_description(description)?;
        self.description = description.to_owned();
        Ok(())
    }

    pub fn id(&self) -> GroupId {
        self.id
    }

    pub fn name(&self) -> &GroupName {
        &self.name
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    /// The roles given to the group, by name. Give and take them through the
    /// [`GroupRepository`](crate::GroupRepository).
    pub fn roles(&self) -> &[RoleName] {
        &self.roles
    }

    /// The policies attached to the group, by name.
    pub fn policies(&self) -> &[PolicyName] {
        &self.policies
    }
}

/// A member of a group: a principal's id, and when it was added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Member {
    pub principal_id: Uuid,
    pub added_at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_names_are_simple_identifiers() {
        for good in ["engineering", "team_2", "on_call"] {
            assert!(GroupName::parse(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "Engineering",
            "2team",
            "on-call",
            "team ",
            &"a".repeat(64),
        ] {
            assert_eq!(
                GroupName::parse(bad),
                Err(AccessError::InvalidGroupName),
                "{bad}"
            );
        }
    }

    #[test]
    fn a_group_name_has_at_most_63_characters_and_its_refusal_says_so() {
        assert!(GroupName::parse(&"a".repeat(63)).is_ok());
        let err = GroupName::parse(&"a".repeat(64)).unwrap_err();
        assert_eq!(err, AccessError::InvalidGroupName);
        assert!(err.to_string().contains("1 to 63"), "{err}");
    }

    #[test]
    fn a_group_keeps_each_role_and_policy_once_in_order() {
        let role = |name| RoleName::parse(name).unwrap();
        let policy = |name| PolicyName::parse(name).unwrap();

        let group = Group::restore(
            GroupId::generate(),
            GroupName::parse("engineering").unwrap(),
            String::new(),
            vec![role("support"), role("admin"), role("support")],
            vec![policy("Write"), policy("Read"), policy("Write")],
        );

        assert_eq!(group.roles(), [role("admin"), role("support")]);
        assert_eq!(group.policies(), [policy("Read"), policy("Write")]);
    }

    #[test]
    fn descriptions_are_limited() {
        let name = GroupName::parse("engineering").unwrap();
        let mut group = Group::create(name, "Builds things.").unwrap();

        assert_eq!(
            group.describe(&"x".repeat(1001)),
            Err(AccessError::InvalidDescription)
        );
        assert_eq!(
            group.describe("Builds\u{0}things."),
            Err(AccessError::InvalidDescription)
        );
        assert_eq!(group.description(), "Builds things.");
    }
}
