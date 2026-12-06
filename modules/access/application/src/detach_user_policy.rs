use std::sync::Arc;

use access_domain::{
    KnownPrincipals, PolicyName, PolicyRepository, Principal,
    authorization::{self, DETACH_USER_POLICY, POLICY_NAME},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};

use crate::lookup::{existing_policy, known_principal};

/// Detaches a policy from one user or service account: it no longer
/// applies to that principal, unless one of its roles or groups has it too.
/// Detaching a policy that is not attached changes nothing. Needs
/// `access:DetachUserPolicy` on the principal, with `access:PolicyName`,
/// and the id to be a principal of that kind: a right over users does not
/// reach a service account's policies.
#[derive(Clone)]
pub struct DetachUserPolicy {
    authorizer: Arc<dyn Authorizer>,
    policies: Arc<dyn PolicyRepository>,
    principals: Arc<dyn KnownPrincipals>,
    clock: Arc<dyn Clock>,
}

impl DetachUserPolicy {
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
        let request = DETACH_USER_POLICY
            .on(principal.resource())
            .with(POLICY_NAME, policy);
        self.authorizer.authorize(actor, &request).await?;
        let policy = PolicyName::parse(policy)?;
        existing_policy(self.policies.as_ref(), &policy).await?;
        known_principal(self.principals.as_ref(), principal).await?;
        let change = Change::new(
            actor,
            DETACH_USER_POLICY,
            principal.resource(),
            self.clock.now(),
        )
        .related(authorization::policy(policy.as_str()))
        .principal(principal.id());
        if self
            .policies
            .detach_from(principal.id(), &policy, &change)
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
    use kernel::Actor;

    use crate::testing::Harness;

    #[tokio::test]
    async fn detaches_a_policy_from_a_user_once_attached() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let ada = harness.user_with(&[]).await;
        harness.attach_to_user(&ada, "AccessReadOnlyAccess").await;
        let detach = |policy| {
            harness.use_cases.detach_user_policy.execute(
                &admin,
                Principal::User(ada.user_id().unwrap()),
                policy,
            )
        };

        detach("AccessReadOnlyAccess").await.unwrap();
        detach("AccessReadOnlyAccess").await.unwrap();

        let own = harness
            .use_cases
            .list_user_policies
            .execute(&admin, Principal::User(ada.user_id().unwrap()))
            .await
            .unwrap();
        assert!(own.is_empty());
        assert_eq!(
            detach("Missing").await.unwrap_err().code(),
            "access.unknown_policy"
        );
    }

    /// Grants are kept by id: a right over `urn:bento::users:user/*` must not
    /// reach a service account's, whose resource is
    /// `urn:bento::identity:service-account/<id>`.
    #[tokio::test]
    async fn a_right_over_users_does_not_reach_a_service_accounts_grants() {
        let harness = Harness::new().await;
        harness
            .put_policy(
                "ManageUserGrants",
                serde_json::json!({ "Statement": {
                    "Effect": "Allow",
                    "Action": [
                        "access:DetachUserPolicy",
                        "access:ListUserPolicies",
                        "access:ListUserRoles",
                        "access:ListUserGroups"
                    ],
                    "Resource": "urn:bento::users:user/*"
                } }),
            )
            .await;
        let lead = harness.user_with(&[]).await;
        harness.attach_to_user(&lead, "ManageUserGrants").await;
        let robot = harness.service_account_with(&[]).await;
        harness.attach_to_user(&robot, "AccessReadOnlyAccess").await;
        let id = robot.service_account_id().unwrap();
        let as_user = Principal::User(id);
        let use_cases = &harness.use_cases;

        let detached = use_cases
            .detach_user_policy
            .execute(&lead, as_user, "AccessReadOnlyAccess")
            .await;
        let policies = use_cases.list_user_policies.execute(&lead, as_user).await;
        let roles = use_cases.list_user_roles.execute(&lead, as_user).await;
        let groups = use_cases.list_user_groups.execute(&lead, as_user).await;

        assert_eq!(detached.unwrap_err().code(), "access.unknown_user");
        assert_eq!(policies.unwrap_err().code(), "access.unknown_user");
        assert_eq!(roles.unwrap_err().code(), "access.unknown_user");
        assert_eq!(groups.unwrap_err().code(), "access.unknown_user");
        let kept = use_cases
            .list_user_policies
            .execute(&Actor::system(), Principal::ServiceAccount(id))
            .await
            .unwrap();
        assert_eq!(kept.len(), 1, "the service account keeps its policy");
    }
}
