use std::fmt;

use crate::AccessError;

/// A role's name: lower-case letters, digits and underscores, starting with
/// a letter, at most 63 characters. Matches the check in the migration.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RoleName(String);

impl RoleName {
    pub fn parse(raw: &str) -> Result<Self, AccessError> {
        let valid = raw.len() <= 63
            && raw.starts_with(|c: char| c.is_ascii_lowercase())
            && raw
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if valid {
            Ok(Self(raw.to_owned()))
        } else {
            Err(AccessError::InvalidRoleName)
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for RoleName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A named set of grants. Roles are defined in the module's migrations, so
/// there is no way to create one at run time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Role {
    name: RoleName,
    description: String,
    grants: Vec<String>,
}

impl Role {
    /// Rebuilds a role from storage. For repository adapters only.
    pub fn restore(name: RoleName, description: impl Into<String>, grants: Vec<String>) -> Self {
        Self {
            name,
            description: description.into(),
            grants,
        }
    }

    pub fn name(&self) -> &RoleName {
        &self.name
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    /// Permission names (`users.list`) or wildcards (`orders.*`, `*`).
    pub fn grants(&self) -> &[String] {
        &self.grants
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_names_are_simple_identifiers() {
        for good in ["admin", "support", "billing_admin2"] {
            assert!(RoleName::parse(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "Admin",
            "2admin",
            "billing-admin",
            "admin ",
            &"a".repeat(64),
        ] {
            assert_eq!(
                RoleName::parse(bad),
                Err(AccessError::InvalidRoleName),
                "{bad}"
            );
        }
    }
}
