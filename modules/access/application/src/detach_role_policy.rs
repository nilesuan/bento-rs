use std::sync::Arc;

use access_domain::{
    PolicyName, PolicyRepository, RoleName, RoleRepository,
    authorization::{self, DETACH_ROLE_POLICY, POLICY_NAME},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};

use crate::lookup::{existing_policy, existing_role};

/// Detaches a policy from a role, built-in ones included. Detaching a
/// policy that is not attached changes nothing. A built-in policy detached
/// from a built-in role stays detached across restarts.
///
/// Needs `access:DetachRolePolicy` on `urn:bento::access:role/<role>`, with
/// `access:PolicyName` in the request.
#[derive(Clone)]
pub struct DetachRolePolicy {
    authorizer: Arc<dyn Authorizer>,
    roles: Arc<dyn RoleRepository>,
    policies: Arc<dyn PolicyRepository>,
    clock: Arc<dyn Clock>,
}

impl DetachRolePolicy {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        roles: Arc<dyn RoleRepository>,
        policies: Arc<dyn PolicyRepository>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            roles,
            policies,
            clock,
        }
    }

    pub async fn execute(&self, actor: &Actor, role: &str, policy: &str) -> Result<(), AppError> {
        let request = DETACH_ROLE_POLICY
            .on(authorization::role(role))
            .with(POLICY_NAME, policy);
        self.authorizer.authorize(actor, &request).await?;
        let role = RoleName::parse(role)?;
        let policy = PolicyName::parse(policy)?;
        existing_role(self.roles.as_ref(), &role).await?;
        existing_policy(self.policies.as_ref(), &policy).await?;
        let change = Change::new(
            actor,
            DETACH_ROLE_POLICY,
            authorization::role(role.as_str()),
            self.clock.now(),
        )
        .related(authorization::policy(policy.as_str()));
        if self.roles.detach(&role, &policy, &change).await? {
            change.trace();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::Harness;

    #[tokio::test]
    async fn detaches_once_and_knows_the_names() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let detach = |role, policy| {
            harness
                .use_cases
                .detach_role_policy
                .execute(&admin, role, policy)
        };

        detach("authenticated", "AccessSelfService").await.unwrap();
        detach("authenticated", "AccessSelfService").await.unwrap();

        assert!(harness.policies_of("authenticated").await.is_empty());
        assert_eq!(
            detach("wizard", "AccessSelfService")
                .await
                .unwrap_err()
                .code(),
            "access.unknown_role"
        );
        assert_eq!(
            detach("support", "Missing").await.unwrap_err().code(),
            "access.unknown_policy"
        );
    }
}
