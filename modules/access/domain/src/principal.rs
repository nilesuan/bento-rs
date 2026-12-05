use kernel::Actor;
use uuid::Uuid;

use crate::{AccessError, RoleName, authorization};

/// A caller that roles, groups and policies apply to. Another module keeps
/// each kind: the users module its users, the identity module its service
/// accounts. Here, a principal is only its id and its kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Principal {
    User(Uuid),
    ServiceAccount(Uuid),
}

impl Principal {
    /// The principal that `actor` is, if it is a user or a service account.
    pub fn of(actor: &Actor) -> Option<Self> {
        actor
            .user_id()
            .map(Self::User)
            .or(actor.service_account_id().map(Self::ServiceAccount))
    }

    pub fn id(self) -> Uuid {
        match self {
            Self::User(id) | Self::ServiceAccount(id) => id,
        }
    }

    /// What the access actions about this principal act on: listing its
    /// roles, groups and policies, and attaching policies to it.
    pub fn resource(self) -> String {
        match self {
            Self::User(id) => authorization::user(id),
            Self::ServiceAccount(id) => authorization::service_account(id),
        }
    }

    /// The role that every principal of this kind holds without being
    /// given it.
    pub fn implicit_role(self) -> RoleName {
        match self {
            Self::User(_) => RoleName::authenticated(),
            Self::ServiceAccount(_) => RoleName::service(),
        }
    }

    /// The error for a principal of this kind that does not exist.
    pub fn unknown(self) -> AccessError {
        match self {
            Self::User(_) => AccessError::UnknownUser,
            Self::ServiceAccount(_) => AccessError::UnknownServiceAccount,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn users_and_service_accounts_are_principals_and_the_rest_are_not() {
        let id = Uuid::now_v7();

        assert_eq!(Principal::of(&Actor::user(id)), Some(Principal::User(id)));
        assert_eq!(
            Principal::of(&Actor::service_account(id)),
            Some(Principal::ServiceAccount(id))
        );
        assert_eq!(Principal::of(&Actor::anonymous()), None);
        assert_eq!(Principal::of(&Actor::system()), None);
    }

    #[test]
    fn each_kind_has_its_resource_and_implicit_role() {
        let id = Uuid::nil();

        assert_eq!(
            Principal::User(id).resource(),
            "urn:bento::users:user/00000000-0000-0000-0000-000000000000"
        );
        assert_eq!(
            Principal::ServiceAccount(id).resource(),
            "urn:bento::identity:service-account/00000000-0000-0000-0000-000000000000"
        );
        assert_eq!(
            Principal::User(id).implicit_role(),
            RoleName::authenticated()
        );
        assert_eq!(
            Principal::ServiceAccount(id).implicit_role(),
            RoleName::service()
        );
    }
}
