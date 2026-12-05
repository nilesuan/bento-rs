use std::fmt;

use chrono::{DateTime, Utc};

use crate::{AccessError, PolicyDocument, PolicyId, id::built_in_id};

/// A policy's name: 1 to 128 letters, digits and `+=,.@_-`, as in IAM, but
/// not dots alone: `.` and `..` are dot segments, which clients resolve in a
/// URL, so no REST route could reach the policy. Built-in ones are
/// PascalCase: `OrdersReadOnlyAccess`.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PolicyName(String);

impl PolicyName {
    pub fn parse(raw: &str) -> Result<Self, AccessError> {
        let valid = (1..=128).contains(&raw.len())
            && raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+=,.@_-".contains(&b))
            && !raw.bytes().all(|b| b == b'.');
        if valid {
            Ok(Self(raw.to_owned()))
        } else {
            Err(AccessError::InvalidPolicyName)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PolicyName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The longest description a policy or a role may have, in characters.
pub const MAX_DESCRIPTION_CHARS: usize = 1_000;

/// At most [`MAX_DESCRIPTION_CHARS`], and no control character but line
/// breaks and tabs: Postgres cannot store a NUL, and the rest are never text.
pub(crate) fn check_description(description: &str) -> Result<(), AccessError> {
    let allowed = |c: char| !c.is_control() || matches!(c, '\n' | '\r' | '\t');
    if description.chars().count() <= MAX_DESCRIPTION_CHARS && description.chars().all(allowed) {
        Ok(())
    } else {
        Err(AccessError::InvalidDescription)
    }
}

/// A named policy document, attached to roles.
///
/// Built-in policies ship with the code (`kernel::BuiltInPolicy`); the
/// access module installs them at startup, keeps them in step with the code,
/// and refuses to change or delete them. Admins create the others.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    id: PolicyId,
    name: PolicyName,
    description: String,
    document: PolicyDocument,
    built_in: bool,
    created_at: DateTime<Utc>,
    updated_at: DateTime<Utc>,
}

impl Policy {
    /// A policy made by an admin.
    pub fn create(
        name: PolicyName,
        description: &str,
        document: PolicyDocument,
        now: DateTime<Utc>,
    ) -> Result<Self, AccessError> {
        check_description(description)?;
        Ok(Self {
            id: PolicyId::generate(),
            name,
            description: description.to_owned(),
            document,
            built_in: false,
            created_at: now,
            updated_at: now,
        })
    }

    /// A policy that ships with the code. Its id comes from its name, so
    /// that it is the same wherever it is installed.
    pub fn built_in(
        name: PolicyName,
        description: &str,
        document: PolicyDocument,
        now: DateTime<Utc>,
    ) -> Result<Self, AccessError> {
        Ok(Self {
            id: PolicyId::from_uuid(built_in_id("policy", name.as_str())),
            built_in: true,
            ..Self::create(name, description, document, now)?
        })
    }

    /// Rebuilds a policy from storage. For repository adapters only.
    pub fn restore(
        id: PolicyId,
        name: PolicyName,
        description: String,
        document: PolicyDocument,
        built_in: bool,
        created_at: DateTime<Utc>,
        updated_at: DateTime<Utc>,
    ) -> Self {
        Self {
            id,
            name,
            description,
            document,
            built_in,
            created_at,
            updated_at,
        }
    }

    /// Replaces the description and the document. Built-in policies change
    /// only with the code: they refuse.
    pub fn revise(
        &mut self,
        description: &str,
        document: PolicyDocument,
        now: DateTime<Utc>,
    ) -> Result<(), AccessError> {
        if self.built_in {
            return Err(AccessError::BuiltInPolicy);
        }
        check_description(description)?;
        self.description = description.to_owned();
        self.document = document;
        self.updated_at = now;
        Ok(())
    }

    /// Brings a built-in policy in step with the code. Returns whether
    /// anything changed.
    pub fn sync_built_in(
        &mut self,
        description: &str,
        document: PolicyDocument,
        now: DateTime<Utc>,
    ) -> bool {
        if self.built_in && self.description == description && self.document == document {
            return false;
        }
        self.built_in = true;
        self.description = description.to_owned();
        self.document = document;
        self.updated_at = now;
        true
    }

    pub fn id(&self) -> PolicyId {
        self.id
    }

    pub fn name(&self) -> &PolicyName {
        &self.name
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn document(&self) -> &PolicyDocument {
        &self.document
    }

    pub fn is_built_in(&self) -> bool {
        self.built_in
    }

    pub fn created_at(&self) -> DateTime<Utc> {
        self.created_at
    }

    pub fn updated_at(&self) -> DateTime<Utc> {
        self.updated_at
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn document(action: &str) -> PolicyDocument {
        PolicyDocument::from_value(&json!({
            "Statement": { "Effect": "Allow", "Action": action, "Resource": "*" }
        }))
        .unwrap()
    }

    fn at(seconds: i64) -> DateTime<Utc> {
        DateTime::from_timestamp(seconds, 0).unwrap()
    }

    #[test]
    fn policy_names_follow_iam() {
        for good in [
            "OrdersReadOnlyAccess",
            "team-a.read@v2",
            "a",
            ".hidden",
            "a..b",
            &"a".repeat(128),
        ] {
            assert!(PolicyName::parse(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "has space",
            "slash/no",
            "ünïcode",
            ".",
            "..",
            "...",
            &"a".repeat(129),
        ] {
            assert_eq!(
                PolicyName::parse(bad),
                Err(AccessError::InvalidPolicyName),
                "{bad}"
            );
        }
    }

    #[test]
    fn admins_revise_their_policies_but_not_built_in_ones() {
        let name = PolicyName::parse("Team").unwrap();
        let mut custom = Policy::create(name.clone(), "v1", document("orders:*"), at(0)).unwrap();
        custom.revise("v2", document("users:*"), at(10)).unwrap();
        assert_eq!(custom.description(), "v2");
        assert_eq!(custom.created_at(), at(0));
        assert_eq!(custom.updated_at(), at(10));

        let mut built_in = Policy::built_in(name, "v1", document("*"), at(0)).unwrap();
        assert_eq!(
            built_in.revise("v2", document("users:*"), at(10)),
            Err(AccessError::BuiltInPolicy)
        );
        assert!(!built_in.sync_built_in("v1", document("*"), at(10)));
        assert!(built_in.sync_built_in("v2", document("*"), at(10)));
        assert_eq!(built_in.updated_at(), at(10));
    }

    #[test]
    fn descriptions_have_a_limit() {
        let long = "x".repeat(MAX_DESCRIPTION_CHARS + 1);

        assert_eq!(
            Policy::create(PolicyName::parse("P").unwrap(), &long, document("*"), at(0)),
            Err(AccessError::InvalidDescription)
        );
    }
}
