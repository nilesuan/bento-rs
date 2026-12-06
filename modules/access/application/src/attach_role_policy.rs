use std::sync::Arc;

use access_domain::{
    PolicyName, PolicyRepository, RoleName, RoleRepository,
    authorization::{self, ATTACH_ROLE_POLICY, POLICY_NAME},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};

use crate::lookup::{existing_policy, existing_role};

/// Attaches a policy to a role, built-in ones included: the role's holders
/// get what it allows at once. Attaching it twice changes nothing.
///
/// Needs `access:AttachRolePolicy` on `urn:bento::access:role/<role>`. The request
/// carries `access:PolicyName`, so a policy can let someone attach some
/// policies but not others.
#[derive(Clone)]
pub struct AttachRolePolicy {
    authorizer: Arc<dyn Authorizer>,
    roles: Arc<dyn RoleRepository>,
    policies: Arc<dyn PolicyRepository>,
    clock: Arc<dyn Clock>,
}

impl AttachRolePolicy {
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
        let request = ATTACH_ROLE_POLICY
            .on(authorization::role(role))
            .with(POLICY_NAME, policy);
        self.authorizer.authorize(actor, &request).await?;
        let role = RoleName::parse(role)?;
        let policy = PolicyName::parse(policy)?;
        existing_role(self.roles.as_ref(), &role).await?;
        existing_policy(self.policies.as_ref(), &policy).await?;
        let change = Change::new(
            actor,
            ATTACH_ROLE_POLICY,
            authorization::role(role.as_str()),
            self.clock.now(),
        )
        .related(authorization::policy(policy.as_str()));
        if self.roles.attach(&role, &policy, &change).await? {
            change.trace();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use kernel::Actor;
    use serde_json::json;

    use crate::testing::Harness;

    #[tokio::test]
    async fn attaches_existing_policies_to_existing_roles_once() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let attach = |role, policy| {
            harness
                .use_cases
                .attach_role_policy
                .execute(&admin, role, policy)
        };

        attach("support", "AccessReadOnlyAccess").await.unwrap();
        attach("support", "AccessReadOnlyAccess").await.unwrap();

        assert_eq!(
            harness.policies_of("support").await,
            ["AccessReadOnlyAccess"]
        );
        assert_eq!(
            attach("wizard", "AccessReadOnlyAccess")
                .await
                .unwrap_err()
                .code(),
            "access.unknown_role"
        );
        assert_eq!(
            attach("support", "Missing").await.unwrap_err().code(),
            "access.unknown_policy"
        );
    }

    #[tokio::test]
    async fn a_policy_may_limit_which_policies_someone_attaches() {
        let harness = Harness::new().await;
        harness
            .put_policy(
                "DelegateOrders",
                json!({ "Statement": {
                    "Effect": "Allow",
                    "Action": "access:AttachRolePolicy",
                    "Resource": "urn:bento::access:role/*",
                    "Condition": { "StringLike": { "access:PolicyName": "Orders*" } }
                } }),
            )
            .await;
        harness
            .put_policy(
                "OrdersRead",
                json!({ "Statement": { "Effect": "Allow", "Action": "orders:GetOrder", "Resource": "*" } }),
            )
            .await;
        harness
            .use_cases
            .attach_role_policy
            .execute(&Actor::system(), "support", "DelegateOrders")
            .await
            .unwrap();
        let lead = harness.user_with(&["support"]).await;
        let attach = |policy| {
            harness
                .use_cases
                .attach_role_policy
                .execute(&lead, "support", policy)
        };

        attach("OrdersRead").await.unwrap();
        assert_eq!(
            attach("AdministratorAccess").await.unwrap_err().code(),
            "authorization.denied"
        );
    }
}
