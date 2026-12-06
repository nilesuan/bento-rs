use std::sync::Arc;

use access_domain::{
    GroupName, GroupRepository, PolicyName, PolicyRepository,
    authorization::{self, ATTACH_GROUP_POLICY, POLICY_NAME},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};

use crate::lookup::{existing_group, existing_policy};

/// Attaches a policy to a group: it applies to the group's members from
/// their next request. Attaching it twice changes nothing.
///
/// Needs `access:AttachGroupPolicy` on `urn:bento::access:group/<group>`. The request
/// carries `access:PolicyName`, so a policy can let someone attach some
/// policies but not others.
#[derive(Clone)]
pub struct AttachGroupPolicy {
    authorizer: Arc<dyn Authorizer>,
    groups: Arc<dyn GroupRepository>,
    policies: Arc<dyn PolicyRepository>,
    clock: Arc<dyn Clock>,
}

impl AttachGroupPolicy {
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
        let request = ATTACH_GROUP_POLICY
            .on(authorization::group(group))
            .with(POLICY_NAME, policy);
        self.authorizer.authorize(actor, &request).await?;
        let group = GroupName::parse(group)?;
        let policy = PolicyName::parse(policy)?;
        existing_group(self.groups.as_ref(), &group).await?;
        existing_policy(self.policies.as_ref(), &policy).await?;
        let change = Change::new(
            actor,
            ATTACH_GROUP_POLICY,
            authorization::group(group.as_str()),
            self.clock.now(),
        )
        .related(authorization::policy(policy.as_str()));
        if self.groups.attach_policy(&group, &policy, &change).await? {
            change.trace();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::Harness;

    #[tokio::test]
    async fn attaches_an_existing_policy_to_an_existing_group_once() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        harness.group("ops", &[], &[]).await;
        let attach = |group, policy| {
            harness
                .use_cases
                .attach_group_policy
                .execute(&admin, group, policy)
        };

        attach("ops", "AccessReadOnlyAccess").await.unwrap();
        attach("ops", "AccessReadOnlyAccess").await.unwrap();

        let groups = harness.use_cases.list_groups.execute(&admin).await.unwrap();
        assert_eq!(groups[0].policies, ["AccessReadOnlyAccess"]);
        for (group, policy, code) in [
            ("nobody", "AccessReadOnlyAccess", "access.unknown_group"),
            ("ops", "Missing", "access.unknown_policy"),
        ] {
            assert_eq!(attach(group, policy).await.unwrap_err().code(), code);
        }
    }
}
