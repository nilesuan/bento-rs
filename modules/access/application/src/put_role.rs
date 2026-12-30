use std::sync::Arc;

use access_domain::{
    AccessError, Role, RoleName, RoleRepository,
    authorization::{self, BUILT_IN_ROLES, PUT_ROLE},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};

use crate::RoleView;

/// Creates a role, or changes the description of an existing one. Needs
/// `access:PutRole` on `urn:bento::access:role/<name>`. A new role has no
/// policies: attach them with [`AttachRolePolicy`](crate::AttachRolePolicy).
///
/// Built-in roles cannot be changed, and no other takes the name of one that
/// somebody deleted from the database: no server would start after that, nor
/// the command that makes the built-in one again
/// ([`InstallBuiltIns::put_back`](crate::InstallBuiltIns::put_back)).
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
            None if ships(&name) => return Err(AccessError::BuiltInRoleIsGone.into()),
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

/// Whether the code ships a role of this name.
fn ships(name: &RoleName) -> bool {
    BUILT_IN_ROLES
        .iter()
        .any(|built_in| built_in.name == name.as_str())
}

#[cfg(test)]
mod tests {
    use kernel::Actor;

    use super::*;
    use crate::testing::{Harness, by_system};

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

    /// Somebody deleted it from the database. An ordinary role under its name
    /// would keep every server, and every command, from starting.
    #[tokio::test]
    async fn makes_no_role_under_the_name_of_a_built_in_one_that_is_gone() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        let support = RoleName::parse("support").unwrap();
        harness.store.delete(&support, &by_system()).await.unwrap();

        let put = &harness.use_cases.put_role;
        let refused = put.execute(&admin, "support", "Ours.").await.unwrap_err();

        assert_eq!(refused.code(), "access.built_in_role");
        assert!(
            refused.message().contains("attach-policy <role> <policy>"),
            "{refused}"
        );
        assert!(harness.store.find(&support).await.unwrap().is_none());
    }
}
