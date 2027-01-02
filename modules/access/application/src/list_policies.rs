use std::sync::Arc;

use access_domain::{
    PolicyRepository,
    authorization::{ALL_POLICIES, GET_POLICY, LIST_POLICIES},
};
use kernel::{AccessRequest, Actor, AppError, Authorizer};

use crate::PolicyView;

/// Lists every policy, by name, with its document. Needs
/// `access:ListPolicies` on `urn:bento::access:policy/*`. Then, since the
/// list shows what reading each policy shows, it asks `access:ListPolicies`
/// and `access:GetPolicy` on the same for each policy, and refuses the whole
/// list if one is refused: a caller who may not read policies may not list
/// them (ADR 0071, ADR 0077).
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
        let permissions = self
            .authorizer
            .authorize_first(actor, &LIST_POLICIES.on(ALL_POLICIES))
            .await?;
        let policies = self.policies.list().await?;
        // A read of a policy asks without its facts, so the asks about each
        // policy are the same, and are made for each policy all the same, as
        // a list whose items have facts makes them.
        let each: Vec<AccessRequest> = policies
            .iter()
            .flat_map(|_policy| [LIST_POLICIES, GET_POLICY].map(|action| action.on(ALL_POLICIES)))
            .collect();
        permissions.authorize_each(&each).await?;
        Ok(policies.iter().map(PolicyView::from).collect())
    }
}

#[cfg(test)]
mod tests {
    use access_domain::{Policy, PolicyName, RoleName};
    use async_trait::async_trait;
    use kernel::{Change, testing::FakeAuthorizer};
    use serde_json::json;
    use uuid::Uuid;

    use super::*;
    use crate::testing::Harness;

    /// Policies that the use case may not read.
    struct Unread;

    #[async_trait]
    impl PolicyRepository for Unread {
        async fn list(&self) -> Result<Vec<Policy>, AppError> {
            panic!("the caller is refused before a policy is read")
        }

        async fn list_what_counts(&self) -> Result<Vec<Policy>, AppError> {
            unreachable!("a start reads these")
        }

        async fn find(&self, _: &PolicyName) -> Result<Option<Policy>, AppError> {
            unreachable!("a list reads them all")
        }

        async fn save(&self, _: &Policy, _: &Change) -> Result<(), AppError> {
            unreachable!("a list changes nothing")
        }

        async fn install(&self, _: &Policy, _: &[RoleName], _: &Change) -> Result<(), AppError> {
            unreachable!("a list changes nothing")
        }

        async fn sync(&self, _: &Policy, _: &Change) -> Result<(), AppError> {
            unreachable!("a list changes nothing")
        }

        async fn delete(&self, _: &PolicyName, _: &Change) -> Result<bool, AppError> {
            unreachable!("a list changes nothing")
        }

        async fn retire(&self, _: &PolicyName, _: u32, _: &Change) -> Result<bool, AppError> {
            unreachable!("a list changes nothing")
        }

        async fn policies_of(&self, _: Uuid) -> Result<Vec<Policy>, AppError> {
            unreachable!("a list reads them all")
        }

        async fn attach_to(&self, _: Uuid, _: &PolicyName, _: &Change) -> Result<bool, AppError> {
            unreachable!("a list changes nothing")
        }

        async fn detach_from(&self, _: Uuid, _: &PolicyName, _: &Change) -> Result<bool, AppError> {
            unreachable!("a list changes nothing")
        }
    }

    #[tokio::test]
    async fn asks_about_each_policy_it_lists_for_both_actions() {
        let harness = Harness::new().await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());
        let list = ListPolicies::new(authorizer.clone(), Arc::new(harness.store.clone()));

        let listed = list.execute(&harness.user_with(&[]).await).await.unwrap();

        let (all, read) = (LIST_POLICIES.on(ALL_POLICIES), GET_POLICY.on(ALL_POLICIES));
        let mut asked = vec![all.clone()];
        for _ in &listed {
            asked.extend([all.clone(), read.clone()]);
        }
        assert_eq!(listed.len(), 3, "the module's built-in policies");
        assert_eq!(
            authorizer.asked(),
            asked,
            "the list, then both actions for each policy, on the list's resource"
        );
        assert_eq!(authorizer.reads(), 1, "of the caller's policies");
    }

    #[tokio::test]
    async fn a_caller_who_may_not_list_policies_is_refused_before_one_is_read() {
        let list = ListPolicies::new(Arc::new(FakeAuthorizer::deny_all()), Arc::new(Unread));

        let user = list.execute(&Actor::user(Uuid::now_v7())).await;
        let anonymous = list.execute(&Actor::anonymous()).await;

        assert_eq!(user.unwrap_err().code(), "authorization.denied");
        assert_eq!(anonymous.unwrap_err().code(), "authentication.required");
    }

    #[tokio::test]
    async fn listing_policies_needs_the_right_to_read_them() {
        let harness = Harness::new().await;
        let both = ["access:ListPolicies", "access:GetPolicy"];
        for (name, statement) in [
            (
                "ListOnly",
                json!({ "Effect": "Allow", "Action": "access:ListPolicies", "Resource": "*" }),
            ),
            (
                "ListAndRead",
                json!({ "Effect": "Allow", "Action": both, "Resource": "*" }),
            ),
            (
                "NoReading",
                json!({ "Effect": "Deny", "Action": "access:GetPolicy", "Resource": "*" }),
            ),
        ] {
            harness
                .put_policy(name, json!({ "Statement": statement }))
                .await;
        }
        let holding = |policies: &'static [&'static str]| {
            let harness = &harness;
            async move {
                let user = harness.user_with(&[]).await;
                for policy in policies {
                    harness.attach_to_user(&user, policy).await;
                }
                user
            }
        };
        let listing = holding(&["ListOnly"]).await;
        let denied_reading = holding(&["ListAndRead", "NoReading"]).await;
        let reading = holding(&["ListAndRead"]).await;
        let list = |actor| harness.use_cases.list_policies.execute(actor);

        let refused = list(&listing).await.unwrap_err();
        let denied = list(&denied_reading).await.unwrap_err();
        let listed = list(&reading).await.unwrap();

        assert_eq!(
            refused.message(),
            "you may not perform access:GetPolicy on urn:bento::access:policy/*: no policy allows it"
        );
        assert_eq!(
            denied.message(),
            "you may not perform access:GetPolicy on urn:bento::access:policy/*: a policy denies it"
        );
        assert_eq!(listed.len(), 6, "the built-in policies and the three above");
    }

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
