use std::sync::Arc;

use access_domain::{
    GroupName, GroupRepository, PolicyName, PolicyRepository,
    authorization::{self, DETACH_GROUP_POLICY, POLICY_NAME},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};

use crate::lookup::{existing_group, existing_policy};

/// Detaches a policy from a group: it no longer applies to the group's
/// members through the group. Detaching a policy that is not attached
/// changes nothing. Needs `access:DetachGroupPolicy` on
/// `urn:bento::access:group/<group>`, with `access:PolicyName`.
#[derive(Clone)]
pub struct DetachGroupPolicy {
    authorizer: Arc<dyn Authorizer>,
    groups: Arc<dyn GroupRepository>,
    policies: Arc<dyn PolicyRepository>,
    clock: Arc<dyn Clock>,
}

impl DetachGroupPolicy {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        groups: Arc<dyn GroupRepository>,
        policies: Arc<dyn PolicyRepository>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            groups,
            policies,
            clock,
        }
    }

    pub async fn execute(&self, actor: &Actor, group: &str, policy: &str) -> Result<(), AppError> {
        let request = DETACH_GROUP_POLICY
            .on(authorization::group(group))
            .with(POLICY_NAME, policy);
        self.authorizer.authorize(actor, &request).await?;
        let group = GroupName::parse(group)?;
        let policy = PolicyName::parse(policy)?;
        existing_group(self.groups.as_ref(), &group).await?;
        existing_policy(self.policies.as_ref(), &policy).await?;
        let change = Change::new(
            actor,
            DETACH_GROUP_POLICY,
            authorization::group(group.as_str()),
            self.clock.now(),
        )
        .related(authorization::policy(policy.as_str()));
        if self.groups.detach_policy(&group, &policy, &change).await? {
            change.trace();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::Harness;

    #[tokio::test]
    async fn detaches_a_policy_once_attached() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        harness.group("ops", &[], &["AccessReadOnlyAccess"]).await;
        let detach = || {
            harness
                .use_cases
                .detach_group_policy
                .execute(&admin, "ops", "AccessReadOnlyAccess")
        };

        detach().await.unwrap();
        detach().await.unwrap();

        let groups = harness.use_cases.list_groups.execute(&admin).await.unwrap();
        assert!(groups[0].policies.is_empty());
    }
}
