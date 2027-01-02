//! Who or what holds something, for the repair of a row that does not count
//! (ADR 0182): `clear-grants` empties its lists, so that it counts again.

use uuid::Uuid;

use crate::{
    AccessError, Group, GroupId, GroupName, Role, RoleId, RoleName,
    authorization::{self, BUILT_IN_ROLES, MODULE_ACCESS},
};

/// Who or what has lists of what it was given, which the signature of its row
/// covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HolderId {
    /// A user or a service account, with its roles, groups and policies. In a
    /// tenant, the row has another id than they do (ADR 0223).
    Principal(Uuid),
    /// With its policies. In a tenant, a built-in role's row has another id
    /// than the role.
    Role(RoleId),
    /// With its roles and policies. Its members have it on lists of theirs.
    Group(GroupId),
}

/// What the row of a holder says that does not count: nothing shows who wrote
/// it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrokenHolder {
    Principal {
        row: Uuid,
        /// Who that is, by their own id. None where nothing says it.
        who: Option<Uuid>,
    },
    /// By the id of the role, for a built-in one too.
    Role {
        id: RoleId,
        name: String,
        description: String,
    },
    Group {
        id: GroupId,
        name: String,
        description: String,
    },
}

/// A holder with nothing on its lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmptyHolder {
    Principal { row: Uuid, who: Option<Uuid> },
    Role(Role),
    Group(Group),
}

/// What was on the lists of a holder until it was emptied.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Emptied {
    pub taken_away: Vec<TakenAway>,
    /// How many have the role or the group on a list of theirs, and so keep
    /// it.
    pub held_by: u64,
}

/// Something that was on a list, by its id, and by the name that it has now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakenAway {
    pub kind: GrantKind,
    pub id: Uuid,
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantKind {
    Role,
    Group,
    Policy,
}

/// The revision of [`BUILT_IN_ROLES`].
const REVISION: u32 = MODULE_ACCESS.revision;

/// The built-in roles, as the code ships them.
fn shipped() -> impl Iterator<Item = Role> {
    BUILT_IN_ROLES.iter().filter_map(|role| {
        let name = RoleName::parse(role.name).ok()?;
        Some(Role::built_in(name, role.description, REVISION))
    })
}

impl BrokenHolder {
    /// The same holder, with nothing on its lists.
    ///
    /// The id of a built-in role says which one it is, so it gets back what
    /// the code says of it, whatever its row does. Of any other role, and of
    /// a group, only the row says what it is called: whoever has it signed
    /// has to look at that. It never gets the name of a built-in role, which
    /// others go by.
    pub fn emptied(self) -> Result<EmptyHolder, AccessError> {
        Ok(match self {
            Self::Principal { row, who } => EmptyHolder::Principal { row, who },
            Self::Role {
                id,
                name,
                description,
            } => {
                if let Some(role) = shipped().find(|role| role.id() == id) {
                    return Ok(EmptyHolder::Role(role));
                }
                // Derived from a name, as only a built-in role's is.
                if id.as_uuid().get_version_num() == 8 {
                    return Err(AccessError::OfAnotherRelease);
                }
                let name = RoleName::parse(&name)?;
                if shipped().any(|role| *role.name() == name) {
                    return Err(AccessError::NameTaken);
                }
                EmptyHolder::Role(Role::restore(
                    id,
                    name,
                    description,
                    false,
                    None,
                    Vec::new(),
                ))
            }
            Self::Group {
                id,
                name,
                description,
            } => EmptyHolder::Group(Group::restore(
                id,
                GroupName::parse(&name)?,
                description,
                Vec::new(),
                Vec::new(),
            )),
        })
    }
}

impl EmptyHolder {
    pub fn id(&self) -> HolderId {
        match self {
            Self::Principal { row, .. } => HolderId::Principal(*row),
            Self::Role(role) => HolderId::Role(role.id()),
            Self::Group(group) => HolderId::Group(group.id()),
        }
    }

    /// What the record of its emptying names: where nothing says who somebody
    /// is, by the id of their row.
    pub fn urn(&self) -> String {
        match self {
            Self::Principal { row, who } => authorization::principal(who.unwrap_or(*row)),
            Self::Role(role) => authorization::role(role.name().as_str()),
            Self::Group(group) => authorization::group(group.name().as_str()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_role(id: Uuid, name: &str) -> BrokenHolder {
        BrokenHolder::Role {
            id: RoleId::from_uuid(id),
            name: name.to_owned(),
            description: "As the row says.".to_owned(),
        }
    }

    fn admin() -> Role {
        shipped()
            .find(|role| role.name().as_str() == "admin")
            .expect("it ships")
    }

    /// Whoever can write to the database may have renamed it, or have it look
    /// like an ordinary one.
    #[test]
    fn a_built_in_role_is_what_the_code_says_whatever_its_row_does() {
        let id = admin().id().as_uuid();
        for name in ["admin", "support", "mine", "not a name"] {
            let emptied = a_role(id, name).emptied().expect("it ships");
            assert_eq!(emptied, EmptyHolder::Role(admin()), "{name}");
            assert_eq!(emptied.id(), HolderId::Role(admin().id()));
            assert_eq!(emptied.urn(), "urn:bento::access:role/admin");
        }
    }

    #[test]
    fn an_ordinary_role_keeps_its_name_unless_that_is_a_built_in_ones() {
        let id = Uuid::now_v7();
        let refused = |name| a_role(id, name).emptied().expect_err("it is refused");

        let Ok(EmptyHolder::Role(role)) = a_role(id, "editor").emptied() else {
            panic!("a role");
        };
        assert_eq!(role.id().as_uuid(), id);
        assert_eq!(role.name().as_str(), "editor");
        assert_eq!(role.description(), "As the row says.");
        assert!(!role.is_built_in() && role.built_in_revision().is_none());
        assert!(role.policies().is_empty());
        for name in ["admin", "authenticated", "anonymous"] {
            assert_eq!(refused(name), AccessError::NameTaken, "{name}");
        }
        assert_eq!(refused("not a name"), AccessError::InvalidRoleName);
    }

    /// Its name was a built-in role's, which this code cannot tell from its
    /// id.
    #[test]
    fn a_built_in_role_of_another_release_is_left_to_that_one() {
        let name = RoleName::parse("auditor").expect("a name");
        let theirs = Role::built_in(name, "", 2).id().as_uuid();
        for name in ["auditor", "admin"] {
            let refused = a_role(theirs, name).emptied();
            assert_eq!(refused, Err(AccessError::OfAnotherRelease), "{name}");
        }
    }

    #[test]
    fn a_group_keeps_its_name_and_a_principal_has_none() {
        let id = Uuid::now_v7();
        let group = BrokenHolder::Group {
            id: GroupId::from_uuid(id),
            name: "staff".to_owned(),
            description: String::new(),
        };
        let emptied = group.emptied().expect("a group");
        assert_eq!(emptied.id(), HolderId::Group(GroupId::from_uuid(id)));
        assert_eq!(emptied.urn(), "urn:bento::access:group/staff");

        let who = Uuid::now_v7();
        for (who, named) in [(Some(who), who), (None, id)] {
            let broken = BrokenHolder::Principal { row: id, who };
            let emptied = broken.emptied().expect("a principal");
            assert_eq!(emptied.id(), HolderId::Principal(id));
            let urn = format!("urn:bento::access:principal/{named}");
            assert_eq!(emptied.urn(), urn, "by their own id, if it says that");
        }
    }
}
