use std::fmt;

use crate::{
    AccessError, PolicyName, RoleId, Synced, built_in::is_newer, id::built_in_id,
    policy::check_description,
};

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
    /// The revision of the built-ins that last wrote it: none for a role an
    /// admin made, or one written before revisions were recorded. A role
    /// that a revision retired keeps it.
    built_in_revision: Option<u32>,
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
            built_in_revision: None,
            policies: Vec::new(),
        })
    }

    /// A role that ships with the code, as `revision` of the built-ins has
    /// it. Its id comes from its name, so that it is the same wherever it
    /// is installed.
    pub fn built_in(name: RoleName, description: &str, revision: u32) -> Self {
        Self {
            id: Self::built_in_id(&name),
            name,
            description: description.to_owned(),
            built_in: true,
            built_in_revision: Some(revision),
            policies: Vec::new(),
        }
    }

    /// The id that the built-in role called `name` has, wherever it is
    /// installed.
    pub fn built_in_id(name: &RoleName) -> RoleId {
        RoleId::from_uuid(built_in_id("role", name.as_str()))
    }

    /// Whether its id is the one that the built-in role of its name has, as
    /// [`Policy::has_built_in_id`](crate::Policy::has_built_in_id) says.
    pub fn has_built_in_id(&self) -> bool {
        self.id == Self::built_in_id(&self.name)
    }

    /// Rebuilds a role from storage. For repository adapters only.
    pub fn restore(
        id: RoleId,
        name: RoleName,
        description: String,
        built_in: bool,
        built_in_revision: Option<u32>,
        mut policies: Vec<PolicyName>,
    ) -> Self {
        policies.sort();
        policies.dedup();
        Self {
            id,
            name,
            description,
            built_in,
            built_in_revision,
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

    /// Marks the role built in, with the description that `revision` of
    /// the built-ins ships, or not built in, for a role that it retires.
    /// Unless a later revision wrote it: an older build, during a rollout
    /// or after a rollback, leaves what a newer one wrote as it is.
    pub fn sync_built_in(&mut self, built_in: Option<&str>, revision: u32) -> Synced {
        if is_newer(self.built_in_revision, revision) {
            return Synced::Newer;
        }
        let before = (self.built_in, self.description.clone());
        match built_in {
            Some(description) => {
                self.built_in = true;
                description.clone_into(&mut self.description);
            }
            None => self.built_in = false,
        }
        let stamped = self.built_in_revision != Some(revision);
        self.built_in_revision = Some(revision);
        if before != (self.built_in, self.description.clone()) {
            Synced::Changed
        } else if stamped {
            Synced::Stamped
        } else {
            Synced::Unchanged
        }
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

    /// The revision of the built-ins that last wrote it: none for a role an
    /// admin made, or one written before revisions were recorded.
    pub fn built_in_revision(&self) -> Option<u32> {
        self.built_in_revision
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
    fn a_role_name_has_at_most_63_characters_and_its_refusal_says_so() {
        assert!(RoleName::parse(&"a".repeat(63)).is_ok());
        let err = RoleName::parse(&"a".repeat(64)).unwrap_err();
        assert_eq!(err, AccessError::InvalidRoleName);
        assert!(err.to_string().contains("1 to 63"), "{err}");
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
        let built_in = Role::built_in(name(), "Support staff.", 1);

        assert_eq!(built_in.id(), Role::built_in(name(), "Anything", 2).id());
        assert!(built_in.has_built_in_id());
        assert!(!Role::create(name(), "").unwrap().has_built_in_id());
        assert_ne!(
            Role::create(name(), "").unwrap().id(),
            Role::create(name(), "").unwrap().id()
        );
    }

    #[test]
    fn built_in_roles_keep_their_description() {
        let mut role = Role::built_in(RoleName::parse("support").unwrap(), "Support staff.", 1);
        assert_eq!(role.describe("Anything"), Err(AccessError::BuiltInRole));

        assert_eq!(
            role.sync_built_in(Some("Support staff."), 1),
            Synced::Unchanged
        );
        assert_eq!(role.sync_built_in(None, 1), Synced::Changed);
        role.describe("Now ours").unwrap();
        assert_eq!(role.description(), "Now ours");
    }

    /// A role that revision 3 retired, which revision 2 ships: the older
    /// build leaves it an ordinary role, and a later one stamps it.
    #[test]
    fn an_older_revision_of_the_built_ins_leaves_a_role_a_later_one_retired() {
        let mut role = Role::built_in(RoleName::parse("auditor").unwrap(), "Reads logs.", 2);
        assert_eq!(role.sync_built_in(None, 3), Synced::Changed);

        assert_eq!(role.sync_built_in(Some("Reads logs."), 2), Synced::Newer);
        assert!(!role.is_built_in());
        assert_eq!(role.built_in_revision(), Some(3));
        assert_eq!(role.sync_built_in(None, 4), Synced::Stamped);
        assert_eq!(role.built_in_revision(), Some(4));
    }

    mod properties {
        use proptest::prelude::*;
        use proptest::string::string_regex;

        use super::*;

        /// A name as the docs describe one, and as the migration's check
        /// lets `access.roles` hold it: `^[a-z][a-z0-9_]{0,62}$`.
        fn is_role_name(name: &str) -> bool {
            name.chars().count() <= 63
                && name.starts_with(|c: char| c.is_ascii_lowercase())
                && name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
        }

        proptest! {
            #[test]
            fn a_role_name_is_what_its_docs_and_its_table_allow(
                raw in prop_oneof![
                    string_regex("[a-z0-9_]{0,66}").unwrap(),
                    string_regex("[a-z][a-z0-9_]{60,64}").unwrap(),
                    prop::collection::vec(
                        prop_oneof![
                            3 => prop::sample::select(
                                &['a', '0', '_', 'A', '-', ' ', 'é', '\u{0}'][..]
                            ),
                            1 => any::<char>(),
                        ],
                        0..12,
                    )
                    .prop_map(String::from_iter),
                ],
            ) {
                prop_assert_eq!(RoleName::parse(&raw).is_ok(), is_role_name(&raw));
            }
        }
    }
}
