use std::fmt;

use uuid::Uuid;

use crate::AppError;

/// Something a role may be allowed to do, named like error codes:
/// `<module>.<action>`, for example `users.list`.
///
/// Each module declares the permissions it checks as constants in its
/// domain (`users_domain::permissions`). The access module grants them to
/// roles, and the identity module puts a user's grants in their access token.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Permission(&'static str);

impl Permission {
    pub const fn new(name: &'static str) -> Self {
        Self(name)
    }

    pub const fn name(self) -> &'static str {
        self.0
    }

    /// Whether `grant` covers this permission: the same name, the module's
    /// wildcard (`users.*`) or everything (`*`).
    pub fn is_granted_by(self, grant: &str) -> bool {
        grant == "*"
            || grant == self.0
            || grant.strip_suffix(".*").is_some_and(|module| {
                self.0
                    .strip_prefix(module)
                    .is_some_and(|rest| rest.starts_with('.'))
            })
    }
}

impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

/// Who is asking.
///
/// Every use case that reads or changes data takes the actor as its first
/// argument and decides with it what the caller may do. Transports never
/// decide: they pass along the actor that the server resolved from the
/// request's access token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Actor {
    /// No access token was presented.
    Anonymous,
    /// A signed-in user, with the grants their access token carries. Grants
    /// are permission names or wildcards (`orders.*`, `*`).
    User { id: Uuid, grants: Vec<String> },
    /// The system itself, such as the command line or a background job. It
    /// may do anything; never build one from a request.
    System,
}

impl Actor {
    pub fn user(id: Uuid, grants: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self::User {
            id,
            grants: grants.into_iter().map(Into::into).collect(),
        }
    }

    /// The signed-in user's id, if the actor is a user.
    pub fn user_id(&self) -> Option<Uuid> {
        match self {
            Self::User { id, .. } => Some(*id),
            Self::Anonymous | Self::System => None,
        }
    }

    /// Whether the actor is the user `id`.
    pub fn is(&self, id: Uuid) -> bool {
        self.user_id() == Some(id)
    }

    /// Whether the actor holds `permission`. The system holds every permission.
    pub fn can(&self, permission: Permission) -> bool {
        match self {
            Self::System => true,
            Self::Anonymous => false,
            Self::User { grants, .. } => grants.iter().any(|grant| permission.is_granted_by(grant)),
        }
    }

    /// The signed-in user's id. Anyone else gets `authentication.required` (401).
    pub fn require_user(&self) -> Result<Uuid, AppError> {
        self.user_id().ok_or_else(authentication_required)
    }

    /// Succeeds for users and the system; anonymous callers get
    /// `authentication.required` (401).
    pub fn require_authenticated(&self) -> Result<(), AppError> {
        match self {
            Self::Anonymous => Err(authentication_required()),
            Self::User { .. } | Self::System => Ok(()),
        }
    }

    /// Succeeds if the actor is the user `owner` or holds `permission`.
    /// Otherwise anonymous callers get `authentication.required` (401) and
    /// users get `otherwise`. Pass the resource's not-found error there, so
    /// that nobody can tell other people's resources from missing ones.
    pub fn require_owner_or(
        &self,
        owner: Uuid,
        permission: Permission,
        otherwise: impl Into<AppError>,
    ) -> Result<(), AppError> {
        if self.is(owner) || self.can(permission) {
            Ok(())
        } else {
            self.require_authenticated()?;
            Err(otherwise.into())
        }
    }

    /// Succeeds if the actor holds `permission`. Otherwise anonymous callers
    /// get `authentication.required` (401) and users get `authorization.denied` (403).
    pub fn require(&self, permission: Permission) -> Result<(), AppError> {
        if self.can(permission) {
            Ok(())
        } else if matches!(self, Self::Anonymous) {
            Err(authentication_required())
        } else {
            Err(AppError::forbidden(
                "authorization.denied",
                format!("you need the {permission} permission to do this"),
            ))
        }
    }
}

fn authentication_required() -> AppError {
    AppError::unauthorized("authentication.required", "sign in to do this")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ErrorKind;

    const LIST_USERS: Permission = Permission::new("users.list");

    #[test]
    fn grants_match_exactly_by_module_or_everything() {
        for grant in ["users.list", "users.*", "*"] {
            assert!(LIST_USERS.is_granted_by(grant), "{grant}");
        }
        for grant in ["users.read_any", "orders.*", "users", "users.lis", "user.*"] {
            assert!(!LIST_USERS.is_granted_by(grant), "{grant}");
        }
    }

    #[test]
    fn only_granted_users_and_the_system_hold_a_permission() {
        let id = Uuid::now_v7();

        assert!(Actor::user(id, ["users.*"]).can(LIST_USERS));
        assert!(Actor::System.can(LIST_USERS));
        assert!(!Actor::user(id, ["orders.*"]).can(LIST_USERS));
        assert!(!Actor::Anonymous.can(LIST_USERS));
    }

    #[test]
    fn anonymous_callers_must_sign_in_and_users_are_denied() {
        let anonymous = Actor::Anonymous.require(LIST_USERS).unwrap_err();
        assert_eq!(anonymous.kind(), ErrorKind::Unauthorized);
        assert_eq!(anonymous.code(), "authentication.required");

        let user = Actor::user(Uuid::now_v7(), Vec::<String>::new())
            .require(LIST_USERS)
            .unwrap_err();
        assert_eq!(user.kind(), ErrorKind::Forbidden);
        assert_eq!(user.code(), "authorization.denied");
    }

    #[test]
    fn owners_and_permission_holders_pass_and_other_users_get_the_fallback() {
        let owner = Uuid::now_v7();
        let not_found = || AppError::not_found("things.not_found", "thing not found");

        assert!(
            Actor::user(owner, Vec::<String>::new())
                .require_owner_or(owner, LIST_USERS, not_found())
                .is_ok()
        );
        assert!(
            Actor::user(Uuid::now_v7(), ["users.list"])
                .require_owner_or(owner, LIST_USERS, not_found())
                .is_ok()
        );
        let stranger = Actor::user(Uuid::now_v7(), Vec::<String>::new())
            .require_owner_or(owner, LIST_USERS, not_found())
            .unwrap_err();
        assert_eq!(stranger.code(), "things.not_found");
        let anonymous = Actor::Anonymous
            .require_owner_or(owner, LIST_USERS, not_found())
            .unwrap_err();
        assert_eq!(anonymous.code(), "authentication.required");
    }

    #[test]
    fn only_users_have_an_id() {
        let id = Uuid::now_v7();

        assert_eq!(Actor::user(id, ["*"]).require_user().unwrap(), id);
        assert!(Actor::user(id, ["*"]).is(id));
        assert_eq!(
            Actor::System.require_user().unwrap_err().code(),
            "authentication.required"
        );
        assert_eq!(Actor::Anonymous.user_id(), None);
    }
}
