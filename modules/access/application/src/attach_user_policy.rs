use std::sync::Arc;

use access_domain::{
    KnownPrincipals, PolicyName, PolicyRepository, Principal,
    authorization::{self, ATTACH_USER_POLICY, POLICY_NAME},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};

use crate::lookup::{existing_policy, known_principal};

/// Attaches a policy to one user or service account: it applies to that
/// principal from its next request, besides what its roles and groups
/// allow. Attaching it twice changes nothing. Roles and groups name what
/// principals do, and suit most grants; a policy on one suits an exception.
///
/// Needs `access:AttachUserPolicy` on the principal, `urn:bento::users:user/<id>` or
/// `urn:bento::identity:service-account/<id>`. The request
/// carries `access:PolicyName`, so a policy can let someone attach some
/// policies but not others.
#[derive(Clone)]
pub struct AttachUserPolicy {
    authorizer: Arc<dyn Authorizer>,
    policies: Arc<dyn PolicyRepository>,
    principals: Arc<dyn KnownPrincipals>,
    clock: Arc<dyn Clock>,
}

impl AttachUserPolicy {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        policies: Arc<dyn PolicyRepository>,
        principals: Arc<dyn KnownPrincipals>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            policies,
            principals,
            clock,
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        principal: Principal,
        policy: &str,
    ) -> Result<(), AppError> {
        let request = ATTACH_USER_POLICY
            .on(principal.resource())
            .with(POLICY_NAME, policy);
        self.authorizer.authorize(actor, &request).await?;
        let policy = PolicyName::parse(policy)?;
        existing_policy(self.policies.as_ref(), &policy).await?;
        known_principal(self.principals.as_ref(), principal).await?;
        let change = Change::new(
            actor,
            ATTACH_USER_POLICY,
            principal.resource(),
            self.clock.now(),
        )
        .related(authorization::policy(policy.as_str()))
        .principal(principal.id());
        if self
            .policies
            .attach_to(principal.id(), &policy, &change)
            .await?
        {
            change.trace();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use access_domain::Principal;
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
                .execute(&admin, Principal::User(user), policy)
        };
        let request = GET_ORDER.on("urn:bento::orders:order/1");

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
            .execute(
                &ada,
                Principal::User(ada.user_id().unwrap()),
                "AdministratorAccess",
            )
            .await;
        assert_eq!(denied.unwrap_err().code(), "authorization.denied");
    }
}
