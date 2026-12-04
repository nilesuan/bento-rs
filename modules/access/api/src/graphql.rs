use access_application::AccessUseCases;
use async_graphql::{Context, Object, Result};
use kernel::ErrorKind;
use uuid::Uuid;
use web::{graphql_actor, graphql_error};

use crate::dto::{PolicyDto, PutPolicyRequest, PutRoleRequest, RoleDto};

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
    /// Every policy, by name. Needs `access:ListPolicies`.
    async fn policies(&self, ctx: &Context<'_>) -> Result<Vec<PolicyDto>> {
        let policies = self
            .use_cases
            .list_policies
            .execute(graphql_actor(ctx))
            .await
            .map_err(graphql_error)?;
        Ok(policies.into_iter().map(PolicyDto::from).collect())
    }

    /// One policy, with its document; null if there is none by that name.
    /// Needs `access:GetPolicy` on `access:policy/<name>`.
    async fn policy(&self, ctx: &Context<'_>, name: String) -> Result<Option<PolicyDto>> {
        match self
            .use_cases
            .get_policy
            .execute(graphql_actor(ctx), &name)
            .await
        {
            Ok(policy) => Ok(Some(policy.into())),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(graphql_error(err)),
        }
    }

    /// Every role, by name, with its policies. Needs `access:ListRoles`.
    async fn roles(&self, ctx: &Context<'_>) -> Result<Vec<RoleDto>> {
        let roles = self
            .use_cases
            .list_roles
            .execute(graphql_actor(ctx))
            .await
            .map_err(graphql_error)?;
        Ok(roles.into_iter().map(RoleDto::from).collect())
    }

    /// The roles a user was given. Everyone may list their own; anyone
    /// else's needs `access:ListUserRoles` on `users:user/<id>`.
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
    /// Creates a policy, or replaces an existing one's description and
    /// document. Needs `access:PutPolicy` on `access:policy/<name>`.
    async fn put_policy(
        &self,
        ctx: &Context<'_>,
        name: String,
        input: PutPolicyRequest,
    ) -> Result<PolicyDto> {
        let policy = self
            .use_cases
            .put_policy
            .execute(graphql_actor(ctx), &name, input.into())
            .await
            .map_err(graphql_error)?;
        Ok(policy.into())
    }

    /// Deletes a policy that no role uses. Needs `access:DeletePolicy`.
    /// Always true.
    async fn delete_policy(&self, ctx: &Context<'_>, name: String) -> Result<bool> {
        self.use_cases
            .delete_policy
            .execute(graphql_actor(ctx), &name)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Creates a role, or changes an existing one's description. Needs
    /// `access:PutRole` on `access:role/<name>`.
    async fn put_role(
        &self,
        ctx: &Context<'_>,
        name: String,
        input: PutRoleRequest,
    ) -> Result<RoleDto> {
        let role = self
            .use_cases
            .put_role
            .execute(graphql_actor(ctx), &name, &input.description)
            .await
            .map_err(graphql_error)?;
        Ok(role.into())
    }

    /// Deletes a role; its holders lose it. Needs `access:DeleteRole`.
    /// Always true.
    async fn delete_role(&self, ctx: &Context<'_>, name: String) -> Result<bool> {
        self.use_cases
            .delete_role
            .execute(graphql_actor(ctx), &name)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Attaches a policy to a role. Needs `access:AttachRolePolicy` on
    /// `access:role/<role>`. Always true.
    async fn attach_role_policy(
        &self,
        ctx: &Context<'_>,
        role: String,
        policy: String,
    ) -> Result<bool> {
        self.use_cases
            .attach_role_policy
            .execute(graphql_actor(ctx), &role, &policy)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Detaches a policy from a role. Needs `access:DetachRolePolicy` on
    /// `access:role/<role>`. Always true.
    async fn detach_role_policy(
        &self,
        ctx: &Context<'_>,
        role: String,
        policy: String,
    ) -> Result<bool> {
        self.use_cases
            .detach_role_policy
            .execute(graphql_actor(ctx), &role, &policy)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Gives a user a role. Needs `access:AssignRole` on
    /// `access:role/<role>`. Always true.
    async fn assign_role(&self, ctx: &Context<'_>, user_id: Uuid, role: String) -> Result<bool> {
        self.use_cases
            .assign_role
            .execute(graphql_actor(ctx), user_id, &role)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Takes a role away from a user. Needs `access:RevokeRole` on
    /// `access:role/<role>`. Always true.
    async fn revoke_role(&self, ctx: &Context<'_>, user_id: Uuid, role: String) -> Result<bool> {
        self.use_cases
            .revoke_role
            .execute(graphql_actor(ctx), user_id, &role)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }
}
