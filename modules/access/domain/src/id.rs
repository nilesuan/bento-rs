//! Every role, policy and group has a UUID, its primary key (ADR 0028).
//! Admins and policies name them; storage links them by id.

use std::fmt;

use sha2::{Digest, Sha256};
use uuid::Uuid;

macro_rules! id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub struct $name(Uuid);

        impl $name {
            /// A new, time-ordered (UUIDv7) id.
            pub fn generate() -> Self {
                Self(Uuid::now_v7())
            }

            pub fn from_uuid(id: Uuid) -> Self {
                Self(id)
            }

            pub fn as_uuid(self) -> Uuid {
                self.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

id!(
    /// A role's id: its primary key, which never changes. Admins and
    /// policies know the role by its name.
    RoleId
);
id!(
    /// A policy's id: its primary key, which never changes. Admins and
    /// roles know the policy by its name.
    PolicyId
);
id!(
    /// A group's id: its primary key, which never changes. Admins and
    /// policies know the group by its name.
    GroupId
);

/// The id of a role or a policy that ships with the code, derived from its
/// kind and its name: instances that install it at the same moment agree on
/// it, and it is the same in every environment. The first 16 bytes of a
/// SHA-256 hash, as a version 8 UUID.
pub(crate) fn built_in_id(kind: &str, name: &str) -> Uuid {
    let mut hash = Sha256::new();
    hash.update(b"access/built-in/v1\0");
    // Neither holds a NUL, so no two kinds and names hash the same bytes.
    hash.update(kind.as_bytes());
    hash.update(b"\0");
    hash.update(name.as_bytes());
    let digest = hash.finalize();
    let bytes = digest
        .first_chunk()
        .expect("a SHA-256 digest is 32 bytes long");
    uuid::Builder::from_custom_bytes(*bytes).into_uuid()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_built_in_id_depends_on_the_kind_and_the_name_alone() {
        assert_eq!(built_in_id("role", "admin"), built_in_id("role", "admin"));
        assert_ne!(built_in_id("role", "admin"), built_in_id("policy", "admin"));
        assert_ne!(built_in_id("role", "admin"), built_in_id("role", "support"));
        assert_eq!(built_in_id("role", "admin").get_version_num(), 8);
    }

    #[test]
    fn the_way_built_in_ids_are_derived_does_not_change() {
        // Changing it would give the built-ins installed from then on other
        // ids than those installed before: a role would have one id in an
        // old environment and another in a new one.
        assert_eq!(
            built_in_id("role", "authenticated").to_string(),
            "719c65b9-28af-80f0-9d8b-a34b807095a1"
        );
    }
}
