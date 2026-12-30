use std::fmt;

use kernel::Timestamp;

use crate::{AccessError, PolicyDocument, PolicyId, Synced, built_in::is_newer, id::built_in_id};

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
    /// The revision of the built-ins that last wrote it: none for a policy
    /// an admin made, or one written before revisions were recorded.
    built_in_revision: Option<u32>,
    created_at: Timestamp,
    updated_at: Timestamp,
}

impl Policy {
    /// A policy made by an admin.
    pub fn create(
        name: PolicyName,
        description: &str,
        document: PolicyDocument,
        now: Timestamp,
    ) -> Result<Self, AccessError> {
        check_description(description)?;
        Ok(Self {
            id: PolicyId::generate(),
            name,
            description: description.to_owned(),
            document,
            built_in: false,
            built_in_revision: None,
            created_at: now,
            updated_at: now,
        })
    }

    /// A policy that ships with the code, as `revision` of the built-ins
    /// has it. Its id comes from its name, so that it is the same wherever
    /// it is installed.
    pub fn built_in(
        name: PolicyName,
        description: &str,
        document: PolicyDocument,
        revision: u32,
        now: Timestamp,
    ) -> Result<Self, AccessError> {
        Ok(Self {
            id: Self::built_in_id(&name),
            built_in: true,
            built_in_revision: Some(revision),
            ..Self::create(name, description, document, now)?
        })
    }

    /// The id that the built-in policy called `name` has, wherever it is
    /// installed.
    pub fn built_in_id(name: &PolicyName) -> PolicyId {
        PolicyId::from_uuid(built_in_id("policy", name.as_str()))
    }

    /// Whether its id is that of the built-in policy of its name. Whoever
    /// writes to the database can call another policy so, and mark it as built
    /// in: it is not that one all the same.
    pub fn has_built_in_id(&self) -> bool {
        self.id == Self::built_in_id(&self.name)
    }

    /// Rebuilds a policy from storage. For repository adapters only.
    #[allow(clippy::too_many_arguments)] // one argument per stored column
    pub fn restore(
        id: PolicyId,
        name: PolicyName,
        description: String,
        document: PolicyDocument,
        built_in: bool,
        built_in_revision: Option<u32>,
        created_at: Timestamp,
        updated_at: Timestamp,
    ) -> Self {
        Self {
            id,
            name,
            description,
            document,
            built_in,
            built_in_revision,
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
        now: Timestamp,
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

    /// Brings a built-in policy in step with `revision` of the built-ins,
    /// unless a later revision wrote it: an older build, during a rollout
    /// or after a rollback, leaves what a newer one wrote as it is.
    pub fn sync_built_in(
        &mut self,
        description: &str,
        document: PolicyDocument,
        revision: u32,
        now: Timestamp,
    ) -> Synced {
        if is_newer(self.built_in_revision, revision) {
            return Synced::Newer;
        }
        let stamped = self.built_in_revision != Some(revision);
        self.built_in_revision = Some(revision);
        if self.built_in && self.description == description && self.document == document {
            return if stamped {
                Synced::Stamped
            } else {
                Synced::Unchanged
            };
        }
        self.built_in = true;
        self.description = description.to_owned();
        self.document = document;
        self.updated_at = now;
        Synced::Changed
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

    /// The revision of the built-ins that last wrote it: none for a policy
    /// an admin made, or one written before revisions were recorded.
    pub fn built_in_revision(&self) -> Option<u32> {
        self.built_in_revision
    }

    pub fn created_at(&self) -> Timestamp {
        self.created_at
    }

    pub fn updated_at(&self) -> Timestamp {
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

    fn at(seconds: i64) -> Timestamp {
        Timestamp::from_timestamp(seconds, 0).unwrap()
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

        let mut built_in = Policy::built_in(name, "v1", document("*"), 1, at(0)).unwrap();
        assert_eq!(
            built_in.revise("v2", document("users:*"), at(10)),
            Err(AccessError::BuiltInPolicy)
        );
        assert_eq!(
            built_in.sync_built_in("v1", document("*"), 1, at(10)),
            Synced::Unchanged
        );
        assert_eq!(
            built_in.sync_built_in("v2", document("*"), 1, at(10)),
            Synced::Changed
        );
        assert_eq!(built_in.updated_at(), at(10));
    }

    #[test]
    fn an_older_revision_of_the_built_ins_leaves_what_a_later_one_wrote() {
        let name = PolicyName::parse("Reports").unwrap();
        let mut policy = Policy::built_in(name, "v3", document("orders:*"), 3, at(0)).unwrap();

        let older = policy.sync_built_in("v2", document("*"), 2, at(10));
        assert_eq!(older, Synced::Newer);
        assert_eq!(
            (policy.description(), policy.built_in_revision()),
            ("v3", Some(3))
        );

        let later = policy.sync_built_in("v3", document("orders:*"), 4, at(20));
        assert_eq!(
            later,
            Synced::Stamped,
            "the same, as the later revision ships it"
        );
        assert_eq!(
            (policy.built_in_revision(), policy.updated_at()),
            (Some(4), at(0))
        );
        let mut before = Policy::restore(
            policy.id(),
            policy.name().clone(),
            "v1".to_owned(),
            document("*"),
            true,
            None,
            at(0),
            at(0),
        );
        assert_eq!(
            before.sync_built_in("v3", document("orders:*"), 1, at(30)),
            Synced::Changed,
            "written before revisions were recorded: older than any"
        );
        assert_eq!(before.built_in_revision(), Some(1));
    }

    #[test]
    fn descriptions_have_a_limit() {
        let long = "x".repeat(MAX_DESCRIPTION_CHARS + 1);

        assert_eq!(
            Policy::create(PolicyName::parse("P").unwrap(), &long, document("*"), at(0)),
            Err(AccessError::InvalidDescription)
        );
    }

    mod properties {
        use proptest::prelude::*;
        use proptest::string::string_regex;

        use super::*;

        /// A name as the docs describe one, and as the migrations' checks
        /// let `access.policies` hold it: `^[A-Za-z0-9+=,.@_-]{1,128}$`,
        /// but not `^\.+$`.
        fn is_policy_name(name: &str) -> bool {
            (1..=128).contains(&name.chars().count())
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "+=,.@_-".contains(c))
                && !name.chars().all(|c| c == '.')
        }

        proptest! {
            #[test]
            fn a_policy_name_is_what_its_docs_and_its_table_allow(
                raw in prop_oneof![
                    string_regex("[A-Za-z0-9+=,.@_-]{0,130}").unwrap(),
                    string_regex("\\.{1,3}").unwrap(),
                    prop::collection::vec(
                        prop_oneof![
                            3 => prop::sample::select(
                                &['a', 'Z', '0', '.', '+', '@', ' ', '/', '*', 'é', '\u{0}'][..]
                            ),
                            1 => any::<char>(),
                        ],
                        0..12,
                    )
                    .prop_map(String::from_iter),
                ],
            ) {
                prop_assert_eq!(PolicyName::parse(&raw).is_ok(), is_policy_name(&raw));
            }
        }
    }
}
