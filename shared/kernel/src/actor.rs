use std::net::IpAddr;

use uuid::Uuid;

use crate::{AppError, TenantId};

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
    tenant: Option<TenantId>,
    visits: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Principal {
    Anonymous,
    User(Uuid),
    ServiceAccount(Uuid),
    System,
}

impl Actor {
    /// A caller without a valid access token.
    pub const fn anonymous() -> Self {
        Self {
            principal: Principal::Anonymous,
            source_ip: None,
            tenant: None,
            visits: false,
        }
    }

    /// A signed-in user.
    pub const fn user(id: Uuid) -> Self {
        Self {
            principal: Principal::User(id),
            source_ip: None,
            tenant: None,
            visits: false,
        }
    }

    /// A service account: another program, calling with an access token
    /// that it got for its client secret. It is not a user: `user_id` is
    /// `None`, so what only a user can do stays closed to it.
    pub const fn service_account(id: Uuid) -> Self {
        Self {
            principal: Principal::ServiceAccount(id),
            source_ip: None,
            tenant: None,
            visits: false,
        }
    }

    /// The system itself: the command line or a background job. Every
    /// [`Authorizer`](crate::Authorizer) allows it everything, so never build
    /// one from anything a request sent.
    pub const fn system() -> Self {
        Self {
            principal: Principal::System,
            source_ip: None,
            tenant: None,
            visits: false,
        }
    }

    /// The same actor, calling from `ip`. `framework` sets it for each request,
    /// so policies can test `request:SourceIp`.
    #[must_use]
    pub fn with_source_ip(mut self, ip: IpAddr) -> Self {
        self.source_ip = Some(ip);
        self
    }

    /// The same actor, in `tenant`, or in none. `framework` sets it from the
    /// caller's access token, or from the job that is run, and never from
    /// anything else that a request says (ADR 0222).
    #[must_use]
    pub fn in_tenant(mut self, tenant: impl Into<Option<TenantId>>) -> Self {
        self.tenant = tenant.into();
        self.visits = false;
        self
    }

    /// The same actor, in `tenant`, which they do not belong to: a system
    /// admin who entered it. They hold nothing of the tenant's, so they may do
    /// there what the deployment's policies let them (ADR 0222).
    #[must_use]
    pub fn visiting(self, tenant: TenantId) -> Self {
        Self {
            visits: true,
            ..self.in_tenant(tenant)
        }
    }

    /// The signed-in user's id, if the actor is a user.
    pub fn user_id(&self) -> Option<Uuid> {
        match self.principal {
            Principal::User(id) => Some(id),
            Principal::Anonymous | Principal::ServiceAccount(_) | Principal::System => None,
        }
    }

    /// The service account's id, if the actor is a service account.
    pub fn service_account_id(&self) -> Option<Uuid> {
        match self.principal {
            Principal::ServiceAccount(id) => Some(id),
            Principal::Anonymous | Principal::User(_) | Principal::System => None,
        }
    }

    /// The id of the caller that roles, groups and policies apply to: a
    /// user or a service account. `None` for anonymous callers and the
    /// system.
    pub fn principal_id(&self) -> Option<Uuid> {
        self.user_id().or(self.service_account_id())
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

    /// The tenant that the actor is in: whose things they act on. `None` for
    /// who is in none, as everyone is where the deployment has no tenants.
    pub fn tenant(&self) -> Option<TenantId> {
        self.tenant
    }

    /// Whether the actor [visits](Self::visiting) the tenant that they are in,
    /// and does not belong to it.
    pub fn is_visiting(&self) -> bool {
        self.visits
    }

    /// Where the request came from, when the server knows.
    pub fn source_ip(&self) -> Option<IpAddr> {
        self.source_ip
    }

    /// The signed-in user's id. Use it for what only a user can do, such as
    /// placing an order for themselves, after the
    /// [`Authorizer`](crate::Authorizer) has said yes.
    ///
    /// A service account gets `authorization.denied` (403): its token is
    /// good, and a new one would not help. Anyone else gets
    /// `authentication.required` (401).
    pub fn require_user(&self) -> Result<Uuid, AppError> {
        match self.principal {
            Principal::User(id) => Ok(id),
            Principal::ServiceAccount(_) => Err(AppError::forbidden(
                "authorization.denied",
                "only a user can do this, not a service account",
            )),
            Principal::Anonymous | Principal::System => Err(authentication_required()),
        }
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
        assert!(!Actor::service_account(Uuid::now_v7()).is_anonymous());
        assert!(!Actor::service_account(Uuid::now_v7()).is_system());
    }

    #[test]
    fn a_service_account_is_a_principal_but_not_a_user() {
        let (user, service) = (Uuid::now_v7(), Uuid::now_v7());
        let robot = Actor::service_account(service);

        assert_eq!(robot.user_id(), None);
        assert!(!robot.is(service));
        assert_eq!(robot.service_account_id(), Some(service));
        assert_eq!(robot.principal_id(), Some(service));
        let refused = robot.require_user().unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Forbidden);
        assert_eq!(refused.code(), "authorization.denied");
        assert_eq!(Actor::user(user).principal_id(), Some(user));
        assert_eq!(Actor::user(user).service_account_id(), None);
        assert_eq!(Actor::anonymous().principal_id(), None);
        assert_eq!(Actor::system().principal_id(), None);
    }

    #[test]
    fn is_in_one_tenant_or_in_none_whoever_it_is() {
        let acme = TenantId::generate();

        for actor in [
            Actor::anonymous(),
            Actor::user(Uuid::now_v7()),
            Actor::service_account(Uuid::now_v7()),
            Actor::system(),
        ] {
            assert_eq!(actor.tenant(), None);
            let in_acme = actor.clone().in_tenant(acme);
            assert_eq!(in_acme.tenant(), Some(acme));
            assert_eq!(in_acme.principal_id(), actor.principal_id());
            assert_ne!(in_acme, actor, "who acts elsewhere is another actor");
            assert_eq!(in_acme.in_tenant(None), actor);
        }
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
