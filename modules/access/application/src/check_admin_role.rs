use std::sync::Arc;

use access_domain::{Admins, PolicyRepository, Power, Powers, Principal, RoleName, RoleRepository};
use kernel::AppError;

use crate::lookup::{existing_policy, existing_role};

/// Tells an operator who is about to give somebody a role that it would give
/// them nothing of the admin's power that it has, since the settings list
/// who may be an admin, and do not list them (ADR 0183).
///
/// [`AssignRole`](crate::AssignRole) gives it all the same: whoever does so
/// through the API may add the id to the settings after it. Only the system
/// asks (ADR 0033).
#[derive(Clone)]
pub struct CheckAdminRole {
    roles: Arc<dyn RoleRepository>,
    policies: Arc<dyn PolicyRepository>,
    powers: Powers,
    admins: Option<Arc<Admins>>,
}

impl CheckAdminRole {
    pub fn new(
        roles: Arc<dyn RoleRepository>,
        policies: Arc<dyn PolicyRepository>,
        powers: Powers,
        admins: Option<Arc<Admins>>,
    ) -> Self {
        Self {
            roles,
            policies,
            powers,
            admins,
        }
    }

    /// The policy of `role` that gives an admin's power, and what of it, if
    /// `principal` is not on the list. None if there is no list, if they are
    /// on it, and for a role that has none.
    pub async fn execute(
        &self,
        principal: Principal,
        role: &str,
    ) -> Result<Option<(String, Power)>, AppError> {
        let Some(admins) = &self.admins else {
            return Ok(None);
        };
        if admins.lists(principal.id()) {
            return Ok(None);
        }
        let role = existing_role(self.roles.as_ref(), &RoleName::parse(role)?).await?;
        for name in role.policies() {
            let policy = existing_policy(self.policies.as_ref(), name).await?;
            if let Some(power) = self.powers.of(policy.document()) {
                return Ok(Some((name.to_string(), power)));
            }
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use access_domain::authorization::PUT_GROUP;
    use kernel::Actor;
    use serde_json::json;

    use super::*;
    use crate::testing::Harness;

    #[tokio::test]
    async fn a_role_with_an_admins_power_is_told_of_for_whoever_is_not_on_the_list() {
        let harness = Harness::new().await;
        let groups = json!({ "Statement": { "Effect": "Allow", "Action": "access:PutGroup", "Resource": "*" } });
        harness.put_policy("Groups", groups).await;
        harness
            .use_cases
            .attach_role_policy
            .execute(&Actor::system(), "support", "Groups")
            .await
            .unwrap();
        harness
            .use_cases
            .put_role
            .execute(&Actor::system(), "reader", "")
            .await
            .unwrap();
        let (ada, bob) = (harness.user_with(&[]).await, harness.user_with(&[]).await);
        let listing = harness.with_admins(&[&ada]).await;
        let check = |harness: &Harness, actor: &Actor, role: &'static str| {
            let check = harness.use_cases.check_admin_role.clone();
            let principal = Principal::of(actor).unwrap();
            async move { check.execute(principal, role).await }
        };

        for (role, given) in [
            (
                "admin",
                Some(("AdministratorAccess".to_owned(), Power::Everything)),
            ),
            (
                "support",
                Some(("Groups".to_owned(), Power::Over(vec![PUT_GROUP]))),
            ),
            ("reader", None),
        ] {
            assert_eq!(check(&listing, &bob, role).await.unwrap(), given, "{role}");
            assert_eq!(check(&listing, &ada, role).await.unwrap(), None);
            assert_eq!(check(&harness, &bob, role).await.unwrap(), None, "no list");
        }
        for (role, code) in [
            ("no_such_role", "access.unknown_role"),
            ("No Role", "access.invalid_role_name"),
        ] {
            let refused = check(&listing, &bob, role).await.unwrap_err();
            assert_eq!(refused.code(), code);
        }
    }
}
