use std::sync::Arc;

use access_domain::{
    AccessError, PolicyName, PolicyRepository,
    authorization::{self, DELETE_POLICY},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};

use crate::lookup::existing_policy;

/// Deletes a policy that is attached to no role, group or user: detach it
/// first. Needs `access:DeletePolicy` on `urn:bento::access:policy/<name>`. Built-in
/// policies cannot be deleted.
#[derive(Clone)]
pub struct DeletePolicy {
    authorizer: Arc<dyn Authorizer>,
    policies: Arc<dyn PolicyRepository>,
    clock: Arc<dyn Clock>,
}

impl DeletePolicy {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        policies: Arc<dyn PolicyRepository>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            policies,
            clock,
        }
    }

    pub async fn execute(&self, actor: &Actor, name: &str) -> Result<(), AppError> {
        self.authorizer
            .authorize(actor, &DELETE_POLICY.on(authorization::policy(name)))
            .await?;
        let name = PolicyName::parse(name)?;
        if existing_policy(self.policies.as_ref(), &name)
            .await?
            .is_built_in()
        {
            return Err(AccessError::BuiltInPolicy.into());
        }
        let change = Change::new(
            actor,
            DELETE_POLICY,
            authorization::policy(name.as_str()),
            self.clock.now(),
        );
        if self.policies.delete(&name, &change).await? {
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
    async fn deletes_policies_that_no_role_uses() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        harness
            .put_policy(
                "Team",
                json!({ "Statement": { "Effect": "Allow", "Action": "orders:*", "Resource": "*" } }),
            )
            .await;
        harness
            .use_cases
            .attach_role_policy
            .execute(&Actor::system(), "support", "Team")
            .await
            .unwrap();
        let delete = |name| harness.use_cases.delete_policy.execute(&admin, name);

        assert_eq!(
            delete("Team").await.unwrap_err().code(),
            "access.policy_in_use"
        );
        harness
            .use_cases
            .detach_role_policy
            .execute(&Actor::system(), "support", "Team")
            .await
            .unwrap();
        delete("Team").await.unwrap();
        assert_eq!(
            delete("Team").await.unwrap_err().code(),
            "access.unknown_policy"
        );
        assert_eq!(
            delete("AdministratorAccess").await.unwrap_err().code(),
            "access.built_in_policy"
        );
    }
}
