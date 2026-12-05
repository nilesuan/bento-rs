use std::sync::Arc;

use access_domain::{
    PolicyRepository,
    authorization::{self, LIST_USER_POLICIES},
};
use kernel::{Actor, AppError, Authorizer};
use uuid::Uuid;

use crate::PolicyView;

/// The policies attached to a user directly, by name: not those of their
/// roles or groups. Needs `access:ListUserPolicies` on `users:user/<id>`:
/// the built-in `AccessSelfService` policy lets every user list their own.
#[derive(Clone)]
pub struct ListUserPolicies {
    authorizer: Arc<dyn Authorizer>,
    policies: Arc<dyn PolicyRepository>,
}

impl ListUserPolicies {
    pub fn new(authorizer: Arc<dyn Authorizer>, policies: Arc<dyn PolicyRepository>) -> Self {
        Self {
            authorizer,
            policies,
        }
    }

    pub async fn execute(&self, actor: &Actor, user_id: Uuid) -> Result<Vec<PolicyView>, AppError> {
        self.authorizer
            .authorize(actor, &LIST_USER_POLICIES.on(authorization::user(user_id)))
            .await?;
        let policies = self.policies.policies_of(user_id).await?;
        Ok(policies.iter().map(PolicyView::from).collect())
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::Harness;

    #[tokio::test]
    async fn users_list_their_own_policies_and_admins_anyones() {
        let harness = Harness::new().await;
        // A policy that grants nothing in access, so that only
        // AccessSelfService can let Ada list her own.
        harness
            .put_policy(
                "ReadOrders",
                serde_json::json!({ "Statement": { "Effect": "Allow", "Action": "orders:GetOrder", "Resource": "*" } }),
            )
            .await;
        let ada = harness.user_with(&[]).await;
        harness.attach_to_user(&ada, "ReadOrders").await;
        let bob = harness.user_with(&[]).await;
        let admin = harness.user_with(&["admin"]).await;
        let list = |actor| {
            harness
                .use_cases
                .list_user_policies
                .execute(actor, ada.user_id().unwrap())
        };

        let own: Vec<String> = list(&ada)
            .await
            .unwrap()
            .into_iter()
            .map(|policy| policy.name)
            .collect();

        assert_eq!(own, ["ReadOrders"]);
        assert_eq!(list(&admin).await.unwrap().len(), 1);
        assert_eq!(list(&bob).await.unwrap_err().code(), "authorization.denied");
    }
}
