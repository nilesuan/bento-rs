use std::sync::Arc;

use access_domain::{
    PolicyName, PolicyRepository,
    authorization::{self, GET_POLICY},
};
use kernel::{Actor, AppError, Authorizer};

use crate::{PolicyView, lookup::existing_policy};

/// One policy, with its document. Needs `access:GetPolicy` on
/// `urn:bento::access:policy/<name>`.
#[derive(Clone)]
pub struct GetPolicy {
    authorizer: Arc<dyn Authorizer>,
    policies: Arc<dyn PolicyRepository>,
}

impl GetPolicy {
    pub fn new(authorizer: Arc<dyn Authorizer>, policies: Arc<dyn PolicyRepository>) -> Self {
        Self {
            authorizer,
            policies,
        }
    }

    pub async fn execute(&self, actor: &Actor, name: &str) -> Result<PolicyView, AppError> {
        self.authorizer
            .authorize(actor, &GET_POLICY.on(authorization::policy(name)))
            .await?;
        let name = PolicyName::parse(name)?;
        let policy = existing_policy(self.policies.as_ref(), &name).await?;
        Ok(PolicyView::from(&policy))
    }
}

#[cfg(test)]
mod tests {
    use kernel::Actor;
    use serde_json::json;

    use crate::testing::Harness;

    #[tokio::test]
    async fn a_policy_may_allow_reading_some_policies_only() {
        let harness = Harness::new().await;
        harness
            .put_policy(
                "TeamPolicies",
                json!({ "Statement": { "Effect": "Allow", "Action": "access:GetPolicy", "Resource": "urn:bento::access:policy/Team*" } }),
            )
            .await;
        harness
            .use_cases
            .attach_role_policy
            .execute(&Actor::system(), "support", "TeamPolicies")
            .await
            .unwrap();
        let support = harness.user_with(&["support"]).await;
        let get = |name| harness.use_cases.get_policy.execute(&support, name);

        assert_eq!(get("TeamPolicies").await.unwrap().name, "TeamPolicies");
        assert_eq!(
            get("TeamMissing").await.unwrap_err().code(),
            "access.unknown_policy"
        );
        assert_eq!(
            get("AdministratorAccess").await.unwrap_err().code(),
            "authorization.denied"
        );
    }
}
