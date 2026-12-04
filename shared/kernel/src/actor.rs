use std::net::IpAddr;

use uuid::Uuid;

use crate::AppError;

/// Who is asking, and from where.
///
/// Every use case that reads or changes data takes the actor as its first
/// argument and asks the [`Authorizer`](crate::Authorizer) whether it may go
/// ahead. Transports never decide: they pass along the actor that the server
/// resolved from the request's access token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    principal: Principal,
    source_ip: Option<IpAddr>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Principal {
    Anonymous,
    User(Uuid),
    System,
}

impl Actor {
    /// A caller without a valid access token.
    pub const fn anonymous() -> Self {
        Self {
            principal: Principal::Anonymous,
            source_ip: None,
        }
    }

    /// A signed-in user.
    pub const fn user(id: Uuid) -> Self {
        Self {
            principal: Principal::User(id),
            source_ip: None,
        }
    }

    /// The system itself: the command line or a background job. Every
    /// [`Authorizer`](crate::Authorizer) allows it everything, so never build
    /// one from anything a request sent.
    pub const fn system() -> Self {
        Self {
            principal: Principal::System,
            source_ip: None,
        }
    }

    /// The same actor, calling from `ip`. `server` sets it for each request,
    /// so policies can test `request:SourceIp`.
    #[must_use]
    pub fn with_source_ip(mut self, ip: IpAddr) -> Self {
        self.source_ip = Some(ip);
        self
    }

    /// The signed-in user's id, if the actor is a user.
    pub fn user_id(&self) -> Option<Uuid> {
        match self.principal {
            Principal::User(id) => Some(id),
            Principal::Anonymous | Principal::System => None,
        }
    }

    /// Whether the actor is the user `id`.
    pub fn is(&self, id: Uuid) -> bool {
        self.user_id() == Some(id)
    }

    pub fn is_anonymous(&self) -> bool {
        self.principal == Principal::Anonymous
    }

    pub fn is_system(&self) -> bool {
        self.principal == Principal::System
    }

    /// Where the request came from, when the server knows.
    pub fn source_ip(&self) -> Option<IpAddr> {
        self.source_ip
    }

    /// The signed-in user's id. Anyone else gets `authentication.required`
    /// (401). Use it for what only a user can do, such as placing an order
    /// for themselves, after the [`Authorizer`](crate::Authorizer) has said yes.
    pub fn require_user(&self) -> Result<Uuid, AppError> {
        self.user_id().ok_or_else(authentication_required)
    }
}

pub(crate) fn authentication_required() -> AppError {
    AppError::unauthorized("authentication.required", "sign in to do this")
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;
    use crate::ErrorKind;

    #[test]
    fn only_users_have_an_id() {
        let id = Uuid::now_v7();

        assert_eq!(Actor::user(id).require_user().unwrap(), id);
        assert!(Actor::user(id).is(id));
        assert!(!Actor::user(id).is(Uuid::now_v7()));
        assert_eq!(Actor::anonymous().user_id(), None);
        let system = Actor::system().require_user().unwrap_err();
        assert_eq!(system.kind(), ErrorKind::Unauthorized);
        assert_eq!(system.code(), "authentication.required");
    }

    #[test]
    fn knows_what_kind_of_caller_it_is() {
        assert!(Actor::anonymous().is_anonymous());
        assert!(Actor::system().is_system());
        assert!(!Actor::user(Uuid::now_v7()).is_anonymous());
        assert!(!Actor::user(Uuid::now_v7()).is_system());
    }

    #[test]
    fn carries_the_source_ip_when_known() {
        let ip = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7));

        assert_eq!(Actor::anonymous().source_ip(), None);
        assert_eq!(
            Actor::user(Uuid::now_v7()).with_source_ip(ip).source_ip(),
            Some(ip)
        );
    }
}
