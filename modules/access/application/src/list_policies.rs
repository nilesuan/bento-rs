use std::sync::Arc;

use access_domain::{
    PolicyRepository,
    authorization::{ALL_POLICIES, LIST_POLICIES},
};
use kernel::{Actor, AppError, Authorizer};

use crate::PolicyView;

/// Lists every policy, by name. Needs `access:ListPolicies` on
/// `urn:bento::access:policy/*`.
#[derive(Clone)]
pub struct ListPolicies {
    authorizer: Arc<dyn Authorizer>,
    policies: Arc<dyn PolicyRepository>,
}

impl ListPolicies {
    pub fn new(authorizer: Arc<dyn Authorizer>, policies: Arc<dyn PolicyRepository>) -> Self {
        Self {
            authorizer,
            policies,
        }
    }

    pub async fn execute(&self, actor: &Actor) -> Result<Vec<PolicyView>, AppError> {
        self.authorizer
            .authorize(actor, &LIST_POLICIES.on(ALL_POLICIES))
            .await?;
        let policies = self.policies.list().await?;
        Ok(policies.iter().map(PolicyView::from).collect())
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::Harness;

    #[tokio::test]
    async fn admins_list_every_policy_and_others_may_not() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let user = harness.user_with(&[]).await;

        let names: Vec<String> = harness
            .use_cases
            .list_policies
            .execute(&admin)
            .await
            .unwrap()
            .into_iter()
            .map(|policy| policy.name)
            .collect();
        let denied = harness
            .use_cases
            .list_policies
            .execute(&user)
            .await
            .unwrap_err();

        assert_eq!(
            names,
            [
                "AccessReadOnlyAccess",
                "AccessSelfService",
                "AdministratorAccess"
            ]
        );
        assert_eq!(denied.code(), "authorization.denied");
    }
}
