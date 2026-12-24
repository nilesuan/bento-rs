use kernel::Timestamp;
use users_domain::{Email, User};
use uuid::Uuid;

/// A user as use cases return it: plain data, safe to hand to any transport.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserView {
    pub id: Uuid,
    /// `to_string` gives it as people should see it, `as_str` exactly.
    pub email: Email,
    pub name: String,
    pub created_at: Timestamp,
}

impl From<&User> for UserView {
    fn from(user: &User) -> Self {
        Self {
            id: user.id().as_uuid(),
            email: user.email().clone(),
            name: user.name().as_str().to_owned(),
            created_at: user.created_at(),
        }
    }
}
