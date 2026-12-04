use std::sync::Arc;

use access_domain::{
    AccessError, KnownUsers, RoleName, RoleRepository,
    authorization::{self, ASSIGN_ROLE},
};
use kernel::{Actor, AppError, Authorizer, Clock};
use uuid::Uuid;

use crate::lookup::existing_role;

/// Gives a user a role. Giving it twice changes nothing. What the role's
/// policies allow applies from the user's next request.
///
/// Needs `access:AssignRole` on `access:role/<role>`, so a policy can let
/// someone hand out some roles but not others. Whoever may give `admin`
/// may make themselves an admin: keep that to admins.
#[derive(Clone)]
pub struct AssignRole {
    authorizer: Arc<dyn Authorizer>,
    roles: Arc<dyn RoleRepository>,
    users: Arc<dyn KnownUsers>,
    clock: Arc<dyn Clock>,
}

impl AssignRole {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        roles: Arc<dyn RoleRepository>,
        users: Arc<dyn KnownUsers>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            roles,
            users,
            clock,
        }
    }

    pub async fn execute(&self, actor: &Actor, user_id: Uuid, role: &str) -> Result<(), AppError> {
        self.authorizer
            .authorize(actor, &ASSIGN_ROLE.on(authorization::role(role)))
            .await?;
        let role = RoleName::parse(role)?;
        if role.is_implicit() {
            return Err(AccessError::ImplicitRole.into());
        }
        existing_role(self.roles.as_ref(), &role).await?;
        if !self.users.exists(user_id).await? {
            return Err(AccessError::UnknownUser.into());
        }
        self.roles.assign(user_id, &role, self.clock.now()).await
    }
}

#[cfg(test)]
mod tests {
    use access_domain::RoleRepository;
    use kernel::Actor;
    use serde_json::json;
    use uuid::Uuid;

    use crate::testing::Harness;

    #[tokio::test]
    async fn gives_a_known_user_a_known_role_once() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let ada = harness.user_with(&[]).await.user_id().unwrap();
        let assign = |user, role| harness.use_cases.assign_role.execute(&admin, user, role);

        assign(ada, "support").await.unwrap();
        assign(ada, "support").await.unwrap();

        let held = harness.store.roles_of(ada).await.unwrap();
        assert_eq!(held.len(), 1);
        assert_eq!(held[0].name().as_str(), "support");
        for (user, role, code) in [
            (ada, "wizard", "access.unknown_role"),
            (ada, "authenticated", "access.implicit_role"),
            (Uuid::now_v7(), "support", "access.unknown_user"),
        ] {
            assert_eq!(assign(user, role).await.unwrap_err().code(), code, "{role}");
        }
    }

    #[tokio::test]
    async fn a_policy_may_limit_which_roles_someone_gives() {
        let harness = Harness::new().await;
        harness
            .put_policy(
                "SupportLead",
                json!({ "Statement": { "Effect": "Allow", "Action": "access:AssignRole", "Resource": "access:role/support" } }),
            )
            .await;
        harness
            .use_cases
            .attach_role_policy
            .execute(&Actor::system(), "support", "SupportLead")
            .await
            .unwrap();
        let lead = harness.user_with(&["support"]).await;
        let ada = harness.user_with(&[]).await.user_id().unwrap();
        let assign = |role| harness.use_cases.assign_role.execute(&lead, ada, role);

        assign("support").await.unwrap();
        assert_eq!(
            assign("admin").await.unwrap_err().code(),
            "authorization.denied"
        );
    }
}
