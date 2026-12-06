use std::sync::Arc;

use access_domain::{
    AccessError, RoleName, RoleRepository,
    authorization::{self, DELETE_ROLE},
};
use kernel::{Actor, AppError, Authorizer, Change, Clock};

use crate::lookup::existing_role;

/// Deletes a role: its holders lose it and its policies are detached (the
/// policies themselves stay). Needs `access:DeleteRole` on
/// `urn:bento::access:role/<name>`. Built-in roles cannot be deleted.
#[derive(Clone)]
pub struct DeleteRole {
    authorizer: Arc<dyn Authorizer>,
    roles: Arc<dyn RoleRepository>,
    clock: Arc<dyn Clock>,
}

impl DeleteRole {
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

    pub async fn execute(&self, actor: &Actor, name: &str) -> Result<(), AppError> {
        self.authorizer
            .authorize(actor, &DELETE_ROLE.on(authorization::role(name)))
            .await?;
        let name = RoleName::parse(name)?;
        if existing_role(self.roles.as_ref(), &name)
            .await?
            .is_built_in()
        {
            return Err(AccessError::BuiltInRole.into());
        }
        let change = Change::new(
            actor,
            DELETE_ROLE,
            authorization::role(name.as_str()),
            self.clock.now(),
        );
        if self.roles.delete(&name, &change).await? {
            change.trace();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use access_domain::RoleRepository;
    use kernel::Actor;

    use crate::testing::Harness;

    #[tokio::test]
    async fn deleting_a_role_takes_it_from_its_holders() {
        let harness = Harness::new().await;
        let admin = harness.user_with(&["admin"]).await;
        harness
            .use_cases
            .put_role
            .execute(&Actor::system(), "auditor", "")
            .await
            .unwrap();
        let auditor = harness.user_with(&["auditor"]).await;
        let delete = |name| harness.use_cases.delete_role.execute(&admin, name);

        delete("auditor").await.unwrap();

        let held = harness
            .store
            .roles_of(auditor.user_id().unwrap())
            .await
            .unwrap();
        assert!(held.is_empty());
        assert_eq!(
            delete("auditor").await.unwrap_err().code(),
            "access.unknown_role"
        );
        assert_eq!(
            delete("support").await.unwrap_err().code(),
            "access.built_in_role"
        );
    }
}
