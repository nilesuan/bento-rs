use std::sync::Arc;

use access_domain::{
    PolicyName, PolicyRepository,
    authorization::{self, DETACH_USER_POLICY, POLICY_NAME},
};
use kernel::{Actor, AppError, Authorizer};
use uuid::Uuid;

use crate::lookup::existing_policy;

/// Detaches a policy from one user: it no longer applies to them, unless
/// a role or a group of theirs has it too. Detaching a policy that is not
/// attached changes nothing. Needs `access:DetachUserPolicy` on
/// `users:user/<id>`, with `access:PolicyName`.
#[derive(Clone)]
pub struct DetachUserPolicy {
    authorizer: Arc<dyn Authorizer>,
    policies: Arc<dyn PolicyRepository>,
}

impl DetachUserPolicy {
    pub fn new(authorizer: Arc<dyn Authorizer>, policies: Arc<dyn PolicyRepository>) -> Self {
        Self {
            authorizer,
            policies,
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        user_id: Uuid,
        policy: &str,
    ) -> Result<(), AppError> {
        let request = DETACH_USER_POLICY
            .on(authorization::user(user_id))
            .with(POLICY_NAME, policy);
        self.authorizer.authorize(actor, &request).await?;
        let policy = PolicyName::parse(policy)?;
        existing_policy(self.policies.as_ref(), &policy).await?;
        self.policies.detach_from(user_id, &policy).await
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::Harness;

    #[tokio::test]
    async fn detaches_a_policy_from_a_user_once_attached() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let ada = harness.user_with(&[]).await;
        harness.attach_to_user(&ada, "AccessReadOnlyAccess").await;
        let detach = |policy| {
            harness
                .use_cases
                .detach_user_policy
                .execute(&admin, ada.user_id().unwrap(), policy)
        };

        detach("AccessReadOnlyAccess").await.unwrap();
        detach("AccessReadOnlyAccess").await.unwrap();

        let own = harness
            .use_cases
            .list_user_policies
            .execute(&admin, ada.user_id().unwrap())
            .await
            .unwrap();
        assert!(own.is_empty());
        assert_eq!(
            detach("Missing").await.unwrap_err().code(),
            "access.unknown_policy"
        );
    }
}
