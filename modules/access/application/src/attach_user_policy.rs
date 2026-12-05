use std::sync::Arc;

use access_domain::{
    AccessError, KnownUsers, PolicyName, PolicyRepository,
    authorization::{self, ATTACH_USER_POLICY, POLICY_NAME},
};
use kernel::{Actor, AppError, Authorizer, Clock};
use uuid::Uuid;

use crate::lookup::existing_policy;

/// Attaches a policy to one user: it applies to them from their next
/// request, besides what their roles and groups allow. Attaching it twice
/// changes nothing. Roles and groups name what people do, and suit most
/// grants; a policy on one user suits an exception.
///
/// Needs `access:AttachUserPolicy` on `users:user/<id>`. The request
/// carries `access:PolicyName`, so a policy can let someone attach some
/// policies but not others.
#[derive(Clone)]
pub struct AttachUserPolicy {
    authorizer: Arc<dyn Authorizer>,
    policies: Arc<dyn PolicyRepository>,
    users: Arc<dyn KnownUsers>,
    clock: Arc<dyn Clock>,
}

impl AttachUserPolicy {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        policies: Arc<dyn PolicyRepository>,
        users: Arc<dyn KnownUsers>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            policies,
            users,
            clock,
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        user_id: Uuid,
        policy: &str,
    ) -> Result<(), AppError> {
        let request = ATTACH_USER_POLICY
            .on(authorization::user(user_id))
            .with(POLICY_NAME, policy);
        self.authorizer.authorize(actor, &request).await?;
        let policy = PolicyName::parse(policy)?;
        existing_policy(self.policies.as_ref(), &policy).await?;
        if !self.users.exists(user_id).await? {
            return Err(AccessError::UnknownUser.into());
        }
        self.policies
            .attach_to(user_id, &policy, self.clock.now())
            .await
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use crate::testing::{GET_ORDER, Harness};

    #[tokio::test]
    async fn a_policy_attached_to_a_user_applies_to_them_alone() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        harness
            .put_policy(
                "ReadOrders",
                serde_json::json!({ "Statement": { "Effect": "Allow", "Action": "orders:GetOrder", "Resource": "*" } }),
            )
            .await;
        let ada = harness.user_with(&[]).await;
        let bob = harness.user_with(&[]).await;
        let attach = |user, policy| {
            harness
                .use_cases
                .attach_user_policy
                .execute(&admin, user, policy)
        };
        let request = GET_ORDER.on("orders:order/1");

        attach(ada.user_id().unwrap(), "ReadOrders").await.unwrap();
        attach(ada.user_id().unwrap(), "ReadOrders").await.unwrap();

        assert!(harness.allows(&ada, &request).await);
        assert!(!harness.allows(&bob, &request).await);
        for (user, policy, code) in [
            (ada.user_id().unwrap(), "Missing", "access.unknown_policy"),
            (Uuid::now_v7(), "ReadOrders", "access.unknown_user"),
        ] {
            assert_eq!(attach(user, policy).await.unwrap_err().code(), code);
        }
        let denied = harness
            .use_cases
            .attach_user_policy
            .execute(&ada, ada.user_id().unwrap(), "AdministratorAccess")
            .await;
        assert_eq!(denied.unwrap_err().code(), "authorization.denied");
    }
}
