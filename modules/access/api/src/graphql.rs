use access_application::AccessUseCases;
use async_graphql::{Context, Object, Result};
use uuid::Uuid;
use web::{graphql_actor, graphql_error};

use crate::dto::RoleDto;

/// The access fields of the GraphQL `Query` root.
pub struct AccessQuery {
    use_cases: AccessUseCases,
}

impl AccessQuery {
    pub fn new(use_cases: AccessUseCases) -> Self {
        Self { use_cases }
    }
}

#[Object]
impl AccessQuery {
    /// Every role and what it grants. Needs `access.manage`.
    async fn roles(&self, ctx: &Context<'_>) -> Result<Vec<RoleDto>> {
        let roles = self
            .use_cases
            .list_roles
            .execute(graphql_actor(ctx))
            .await
            .map_err(graphql_error)?;
        Ok(roles.into_iter().map(RoleDto::from).collect())
    }

    /// The roles a user holds: your own, or anyone's with `access.manage`.
    async fn user_roles(&self, ctx: &Context<'_>, user_id: Uuid) -> Result<Vec<RoleDto>> {
        let roles = self
            .use_cases
            .list_user_roles
            .execute(graphql_actor(ctx), user_id)
            .await
            .map_err(graphql_error)?;
        Ok(roles.into_iter().map(RoleDto::from).collect())
    }
}

/// The access fields of the GraphQL `Mutation` root.
pub struct AccessMutation {
    use_cases: AccessUseCases,
}

impl AccessMutation {
    pub fn new(use_cases: AccessUseCases) -> Self {
        Self { use_cases }
    }
}

#[Object]
impl AccessMutation {
    /// Gives a user a role. Needs `access.manage`. Always true.
    async fn assign_role(&self, ctx: &Context<'_>, user_id: Uuid, role: String) -> Result<bool> {
        self.use_cases
            .assign_role
            .execute(graphql_actor(ctx), user_id, &role)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Takes a role away from a user. Needs `access.manage`. Always true.
    async fn revoke_role(&self, ctx: &Context<'_>, user_id: Uuid, role: String) -> Result<bool> {
        self.use_cases
            .revoke_role
            .execute(graphql_actor(ctx), user_id, &role)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }
}
