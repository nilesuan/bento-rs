use std::sync::Arc;

use access_domain::{
    Role, RoleName, RoleRepository,
    authorization::{self, PUT_ROLE},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};

use crate::RoleView;

/// Creates a role, or changes the description of an existing one. Needs
/// `access:PutRole` on `urn:bento::access:role/<name>`. Built-in roles cannot be
/// changed. A new role has no policies: attach them with
/// [`AttachRolePolicy`](crate::AttachRolePolicy).
#[derive(Clone)]
pub struct PutRole {
    authorizer: Arc<dyn Authorizer>,
    roles: Arc<dyn RoleRepository>,
    clock: Arc<dyn Clock>,
}

impl PutRole {
    pub fn new(
        authorizer: Arc<dyn Authorizer>,
        roles: Arc<dyn RoleRepository>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            authorizer,
            roles,
            clock,
        }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        name: &str,
        description: &str,
    ) -> Result<RoleView, AppError> {
        self.authorizer
            .authorize(actor, &PUT_ROLE.on(authorization::role(name)))
            .await?;
        let name = RoleName::parse(name)?;
        let role = match self.roles.find(&name).await? {
            Some(mut role) => {
                role.describe(description)?;
                role
            }
            None => Role::create(name.clone(), description)?,
        };
        let change = Change::new(
            actor,
            PUT_ROLE,
            authorization::role(name.as_str()),
            self.clock.now(),
        );
        self.roles.save(&role, &change).await?;
        change.trace();
        Ok(RoleView::from(&role))
    }
}

#[cfg(test)]
mod tests {
    use kernel::Actor;

    use crate::testing::Harness;

    #[tokio::test]
    async fn creates_and_describes_roles_but_not_built_in_ones() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let put =
            |actor, name, description| harness.use_cases.put_role.execute(actor, name, description);

        let created = put(&admin, "auditor", "Reads logs.").await.unwrap();
        let described = put(&admin, "auditor", "Reads every log.").await.unwrap();

        assert!(!created.built_in && created.policies.is_empty());
        assert_eq!(described.description, "Reads every log.");
        for (actor, name, code) in [
            (&admin, "admin", "access.built_in_role"),
            (&admin, "authenticated", "access.built_in_role"),
            (&admin, "Auditor", "access.invalid_role_name"),
            (&Actor::anonymous(), "auditor", "authentication.required"),
        ] {
            assert_eq!(
                put(actor, name, "").await.unwrap_err().code(),
                code,
                "{name}"
            );
        }
    }
}
