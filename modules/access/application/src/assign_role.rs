use std::sync::Arc;

use access_domain::{
    AccessError, KnownPrincipals, Principal, RoleName, RoleRepository,
    authorization::{self, ASSIGN_ROLE},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};

use crate::lookup::existing_role;

/// Gives a user or a service account a role. Giving it twice changes
/// nothing. What the role's policies allow applies from the principal's next
/// request.
///
/// Needs `access:AssignRole` on `urn:bento::access:role/<role>`, so a policy can let
/// someone hand out some roles but not others. Whoever may give `admin`
/// may make themselves an admin: keep that to admins.
#[derive(Clone)]
pub struct AssignRole {
    authorizer: Arc<dyn Authorizer>,
    roles: Arc<dyn RoleRepository>,
    principals: Arc<dyn KnownPrincipals>,
    clock: Arc<dyn Clock>,
}

impl AssignRole {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        roles: Arc<dyn RoleRepository>,
        principals: Arc<dyn KnownPrincipals>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            roles,
            principals,
            clock,
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        principal: Principal,
        role: &str,
    ) -> Result<(), AppError> {
        self.authorizer
            .authorize(actor, &ASSIGN_ROLE.on(authorization::role(role)))
            .await?;
        let role = RoleName::parse(role)?;
        if role.is_implicit() {
            return Err(AccessError::ImplicitRole.into());
        }
        existing_role(self.roles.as_ref(), &role).await?;
        if self.principals.find(principal.id()).await? != Some(principal) {
            return Err(principal.unknown().into());
        }
        let change = Change::new(
            actor,
            ASSIGN_ROLE,
            authorization::role(role.as_str()),
            self.clock.now(),
        )
        .principal(principal.id());
        if self.roles.assign(principal.id(), &role, &change).await? {
            change.trace();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use access_domain::{Principal, RoleRepository};
    use kernel::Actor;
    use serde_json::json;
    use uuid::Uuid;

    use crate::testing::Harness;

    #[tokio::test]
    async fn gives_a_known_user_a_known_role_once() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let ada = harness.user_with(&[]).await.user_id().unwrap();
        let assign = |user, role| {
            harness
                .use_cases
                .assign_role
                .execute(&admin, Principal::User(user), role)
        };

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
                json!({ "Statement": { "Effect": "Allow", "Action": "access:AssignRole", "Resource": "urn:bento::access:role/support" } }),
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
        let assign = |role| {
            harness
                .use_cases
                .assign_role
                .execute(&lead, Principal::User(ada), role)
        };

        assign("support").await.unwrap();
        assert_eq!(
            assign("admin").await.unwrap_err().code(),
            "authorization.denied"
        );
    }

    #[tokio::test]
    async fn gives_a_service_account_a_role_too() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let robot = harness.service_account_with(&[]).await;
        let robot_id = robot.service_account_id().unwrap();
        let ada = harness.user_with(&[]).await.user_id().unwrap();
        let assign = |principal| {
            harness
                .use_cases
                .assign_role
                .execute(&admin, principal, "support")
        };

        assign(Principal::ServiceAccount(robot_id)).await.unwrap();

        assert_eq!(harness.roles_of(&robot).await, ["service", "support"]);
        for (principal, code) in [
            (
                Principal::ServiceAccount(Uuid::now_v7()),
                "access.unknown_service_account",
            ),
            (
                Principal::ServiceAccount(ada),
                "access.unknown_service_account",
            ),
            (Principal::User(robot_id), "access.unknown_user"),
        ] {
            assert_eq!(assign(principal).await.unwrap_err().code(), code);
        }
        let implicit = harness
            .use_cases
            .assign_role
            .execute(&admin, Principal::ServiceAccount(robot_id), "service")
            .await;
        assert_eq!(implicit.unwrap_err().code(), "access.implicit_role");
    }
}
