use std::fmt;

use crate::{AccessError, PolicyName, RoleId, id::built_in_id, policy::check_description};

/// A role's name: lower-case letters, digits and underscores, starting with
/// a letter, at most 63 characters. Matches the check in the migration.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RoleName(String);

impl RoleName {
    /// Held by every signed-in user, without being given.
    pub const AUTHENTICATED: &'static str = "authenticated";
    /// Held by every caller without an access token, without being given.
    pub const ANONYMOUS: &'static str = "anonymous";
    /// Held by every service account, without being given.
    pub const SERVICE: &'static str = "service";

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

    pub fn authenticated() -> Self {
        Self(Self::AUTHENTICATED.to_owned())
    }

    pub fn anonymous() -> Self {
        Self(Self::ANONYMOUS.to_owned())
    }

    pub fn service() -> Self {
        Self(Self::SERVICE.to_owned())
    }

    /// Whether callers hold the role by what they are (a signed-in user, a
    /// service account, or neither) rather than by being given it. Nobody
    /// can be given or lose it.
    pub fn is_implicit(&self) -> bool {
        [Self::AUTHENTICATED, Self::ANONYMOUS, Self::SERVICE].contains(&self.0.as_str())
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

/// A role: who a set of policies applies to. Users are given roles; every
/// signed-in user also holds `authenticated`, and every anonymous caller
/// `anonymous`.
///
/// Built-in roles come from the code and cannot be changed or deleted, but
/// admins may attach and detach their policies and give them to users.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Role {
    id: RoleId,
    name: RoleName,
    description: String,
    built_in: bool,
    policies: Vec<PolicyName>,
}

impl Role {
    /// A role made by an admin, with no policies yet. The implicit roles
    /// are built in, so their names are taken.
    pub fn create(name: RoleName, description: &str) -> Result<Self, AccessError> {
        if name.is_implicit() {
            return Err(AccessError::BuiltInRole);
        }
        check_description(description)?;
        Ok(Self {
            id: RoleId::generate(),
            name,
            description: description.to_owned(),
            built_in: false,
            policies: Vec::new(),
        })
    }

    /// A role that ships with the code. Its id comes from its name, so
    /// that it is the same wherever it is installed.
    pub fn built_in(name: RoleName, description: &str) -> Self {
        Self {
            id: RoleId::from_uuid(built_in_id("role", name.as_str())),
            name,
            description: description.to_owned(),
            built_in: true,
            policies: Vec::new(),
        }
    }

    /// Rebuilds a role from storage. For repository adapters only.
    pub fn restore(
        id: RoleId,
        name: RoleName,
        description: String,
        built_in: bool,
        mut policies: Vec<PolicyName>,
    ) -> Self {
        policies.sort();
        policies.dedup();
        Self {
            id,
            name,
            description,
            built_in,
            policies,
        }
    }

    /// Changes the description. Built-in roles refuse.
    pub fn describe(&mut self, description: &str) -> Result<(), AccessError> {
        if self.built_in {
            return Err(AccessError::BuiltInRole);
        }
        check_description(description)?;
        self.description = description.to_owned();
        Ok(())
    }

    /// Marks the role built in (it ships with the code) or not, with the
    /// code's description. Returns whether anything changed.
    pub fn sync_built_in(&mut self, built_in: Option<&str>) -> bool {
        let before = (self.built_in, self.description.clone());
        match built_in {
            Some(description) => {
                self.built_in = true;
                description.clone_into(&mut self.description);
            }
            None => self.built_in = false,
        }
        before != (self.built_in, self.description.clone())
    }

    pub fn id(&self) -> RoleId {
        self.id
    }

    pub fn name(&self) -> &RoleName {
        &self.name
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn is_built_in(&self) -> bool {
        self.built_in
    }

    /// The policies attached to the role, by name. Attach and detach them
    /// through the [`RoleRepository`](crate::RoleRepository).
    pub fn policies(&self) -> &[PolicyName] {
        &self.policies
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

    #[test]
    fn authenticated_anonymous_and_service_are_implicit() {
        assert!(RoleName::authenticated().is_implicit());
        assert!(RoleName::anonymous().is_implicit());
        assert!(RoleName::service().is_implicit());
        assert!(!RoleName::parse("admin").unwrap().is_implicit());
    }

    #[test]
    fn admins_cannot_make_an_implicit_role() {
        assert_eq!(
            Role::create(RoleName::authenticated(), ""),
            Err(AccessError::BuiltInRole)
        );
        assert!(Role::create(RoleName::parse("auditor").unwrap(), "Reads logs.").is_ok());
    }

    #[test]
    fn a_built_in_role_has_the_same_id_wherever_it_is_installed() {
        let name = || RoleName::parse("support").unwrap();
        let built_in = Role::built_in(name(), "Support staff.");

        assert_eq!(built_in.id(), Role::built_in(name(), "Anything").id());
        assert_ne!(
            Role::create(name(), "").unwrap().id(),
            Role::create(name(), "").unwrap().id()
        );
    }

    #[test]
    fn built_in_roles_keep_their_description() {
        let mut role = Role::built_in(RoleName::parse("support").unwrap(), "Support staff.");
        assert_eq!(role.describe("Anything"), Err(AccessError::BuiltInRole));

        assert!(!role.sync_built_in(Some("Support staff.")));
        assert!(role.sync_built_in(None));
        role.describe("Now ours").unwrap();
        assert_eq!(role.description(), "Now ours");
    }
}
