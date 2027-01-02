use std::sync::Arc;

use access_domain::{
    AccessError, Catalog, Policy, PolicyDocument, PolicyName, PolicyRepository,
    authorization::{self, PUT_POLICY},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};
use serde_json::Value;

use crate::PolicyView;

/// What [`PutPolicy`] writes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutPolicyInput {
    pub description: String,
    /// The policy document, in the IAM grammar.
    pub document: Value,
}

/// Creates a policy, or replaces the description and document of an
/// existing one; the roles it is attached to get the new document at once.
/// Needs `access:PutPolicy` on `urn:bento::access:policy/<name>`.
///
/// The document must parse, and every action, resource type and condition
/// key in it must exist, so a typo is an error instead of a statement that
/// silently never applies. Built-in policies change only with the code, and
/// no other takes the name of one that this process does not install, since
/// its module is off: the next start with the module on would fail.
#[derive(Clone)]
pub struct PutPolicy {
    authorizer: Arc<dyn Authorizer>,
    policies: Arc<dyn PolicyRepository>,
    catalog: Arc<Catalog>,
    clock: Arc<dyn Clock>,
}

impl PutPolicy {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        policies: Arc<dyn PolicyRepository>,
        catalog: Arc<Catalog>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            policies,
            catalog,
            clock,
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        name: &str,
        input: PutPolicyInput,
    ) -> Result<PolicyView, AppError> {
        self.authorizer
            .authorize(actor, &PUT_POLICY.on(authorization::policy(name)))
            .await?;
        let name = PolicyName::parse(name)?;
        let document = PolicyDocument::from_value(&input.document)?;
        self.catalog.validate_for(&document, actor.tenant())?;
        let now = self.clock.now();
        let policy = match self.policies.find(&name).await? {
            Some(mut policy) => {
                policy.revise(&input.description, document, now)?;
                policy
            }
            None if self.catalog.ships(name.as_str()) => {
                return Err(AccessError::BuiltInPolicy.into());
            }
            None => Policy::create(name.clone(), &input.description, document, now)?,
        };
        let change = Change::new(actor, PUT_POLICY, authorization::policy(name.as_str()), now);
        self.policies.save(&policy, &change).await?;
        change.trace();
        Ok(PolicyView::from(&policy))
    }
}

#[cfg(test)]
mod tests {
    use kernel::{Actor, BuiltInPolicy, ModuleAccess, SystemClock};
    use serde_json::json;

    use super::*;
    use crate::{
        PolicyAuthorizer,
        testing::{Harness, catalog_with},
    };

    fn input(document: Value) -> PutPolicyInput {
        PutPolicyInput {
            description: "Team access.".to_owned(),
            document,
        }
    }

    #[tokio::test]
    async fn creates_then_replaces_a_policy_in_canonical_form() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let put = |document| {
            harness
                .use_cases
                .put_policy
                .execute(&admin, "Team", input(document))
        };

        let created = put(json!({ "Statement": { "Effect": "Allow", "Action": "orders:GetOrder", "Resource": "*" } }))
            .await
            .unwrap();
        let replaced = put(json!({ "Statement": [{ "Effect": "Deny", "Action": ["orders:*"], "Resource": "urn:bento::orders:order/*" }] }))
            .await
            .unwrap();

        assert!(!created.built_in);
        assert_eq!(
            created.document,
            json!({
                "Version": "2012-10-17",
                "Statement": [{ "Effect": "Allow", "Action": "orders:GetOrder", "Resource": "*" }]
            })
        );
        assert_eq!(replaced.created_at, created.created_at);
        assert_eq!(
            replaced.document["Statement"][0]["Action"],
            json!("orders:*")
        );
        assert_eq!(harness.get_policy("Team").await, replaced);
    }

    #[tokio::test]
    async fn refuses_mistakes_built_in_names_and_callers_without_access() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let user = harness.user_with(&[]).await;
        let anything =
            json!({ "Statement": { "Effect": "Allow", "Action": "*", "Resource": "*" } });
        let put = |actor, name, document| {
            harness
                .use_cases
                .put_policy
                .execute(actor, name, input(document))
        };

        let typo = put(
            &admin,
            "Team",
            json!({ "Statement": { "Effect": "Allow", "Action": "orders:GetOrdr", "Resource": "*" } }),
        )
        .await
        .unwrap_err();
        assert_eq!(typo.code(), "access.invalid_policy");
        assert!(
            typo.message()
                .contains("\"orders:GetOrdr\" matches no action"),
            "{typo}"
        );

        for (actor, name, code) in [
            (&admin, "no spaces", "access.invalid_policy_name"),
            (&admin, "AdministratorAccess", "access.built_in_policy"),
            (&user, "Team", "authorization.denied"),
            (&Actor::anonymous(), "Team", "authentication.required"),
        ] {
            let err = put(actor, name, anything.clone()).await.unwrap_err();
            assert_eq!(err.code(), code, "{name}");
        }
    }

    /// Otherwise no server would start once the module is turned on.
    #[tokio::test]
    async fn refuses_the_name_of_a_built_in_policy_whose_module_is_off() {
        const REPORTS: ModuleAccess = ModuleAccess {
            module: "reports",
            actions: &[],
            resource_types: &[],
            condition_keys: &[],
            policies: &[BuiltInPolicy {
                name: "ReportsRead",
                description: "",
                document: r#"{ "Statement": [] }"#,
                attach_to: &[],
            }],
            revision: 1,
            retired_policies: &[],
        };
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let store = Arc::new(harness.store.clone());
        let clock = Arc::new(SystemClock);
        let put_policy = PutPolicy::new(
            Arc::new(PolicyAuthorizer::new(store.clone(), clock.clone())),
            store,
            Arc::new(catalog_with(REPORTS).without_installing(["reports"])),
            clock,
        );
        let put = async |name| {
            let anything = json!({ "Effect": "Allow", "Action": "*", "Resource": "*" });
            let input = input(json!({ "Statement": anything }));
            put_policy.execute(&admin, name, input).await
        };

        let taken = put("ReportsRead").await.unwrap_err();

        assert_eq!(taken.code(), "access.built_in_policy");
        assert!(put("ReportsWrite").await.is_ok());
    }
}
