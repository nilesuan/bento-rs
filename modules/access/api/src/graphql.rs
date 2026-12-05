use access_application::AccessUseCases;
use async_graphql::{Context, Object, Result, connection::Connection};
use kernel::ErrorKind;
use uuid::Uuid;
use web::{connection, graphql_actor, graphql_error, graphql_page};

use crate::dto::{
    GroupDto, MemberDto, PolicyDto, PutGroupRequest, PutPolicyRequest, PutRoleRequest, RoleDto,
};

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

    /// The groups a user is a member of. Everyone may list their own;
    /// anyone else's needs `access:ListUserGroups` on `users:user/<id>`.
    async fn user_groups(&self, ctx: &Context<'_>, user_id: Uuid) -> Result<Vec<GroupDto>> {
        let groups = self
            .use_cases
            .list_user_groups
            .execute(graphql_actor(ctx), user_id)
            .await
            .map_err(graphql_error)?;
        Ok(groups.into_iter().map(GroupDto::from).collect())
    }

    /// The policies attached to a user directly, not through a role or a
    /// group. Everyone may list their own; anyone else's needs
    /// `access:ListUserPolicies` on `users:user/<id>`.
    async fn user_policies(&self, ctx: &Context<'_>, user_id: Uuid) -> Result<Vec<PolicyDto>> {
        let policies = self
            .use_cases
            .list_user_policies
            .execute(graphql_actor(ctx), user_id)
            .await
            .map_err(graphql_error)?;
        Ok(policies.into_iter().map(PolicyDto::from).collect())
    }

    /// Every group, by name, with its roles and policies. Needs
    /// `access:ListGroups`.
    async fn groups(&self, ctx: &Context<'_>) -> Result<Vec<GroupDto>> {
        let groups = self
            .use_cases
            .list_groups
            .execute(graphql_actor(ctx))
            .await
            .map_err(graphql_error)?;
        Ok(groups.into_iter().map(GroupDto::from).collect())
    }

    /// A group's members, the most recently added first, a page at a time:
    /// the `first` members (20, at most 100), added before the member
    /// `after` names, or the `last` ones, added after the member `before`
    /// names. Needs `access:ListGroupMembers` on `access:group/<group>`.
    async fn group_members(
        &self,
        ctx: &Context<'_>,
        group: String,
        first: Option<i32>,
        after: Option<String>,
        last: Option<i32>,
        before: Option<String>,
    ) -> Result<Connection<String, MemberDto>> {
        let page = graphql_page(first, after, last, before)?;
        let members = self
            .use_cases
            .list_group_members
            .execute(graphql_actor(ctx), &group, page)
            .await
            .map_err(graphql_error)?;
        Ok(connection(members))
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

    /// Deletes a policy that is attached to no role, group or user. Needs
    /// `access:DeletePolicy`. Always true.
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

    /// Attaches a policy to a user. Needs `access:AttachUserPolicy` on
    /// `users:user/<id>`. Always true.
    async fn attach_user_policy(
        &self,
        ctx: &Context<'_>,
        user_id: Uuid,
        policy: String,
    ) -> Result<bool> {
        self.use_cases
            .attach_user_policy
            .execute(graphql_actor(ctx), user_id, &policy)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Detaches a policy from a user. Needs `access:DetachUserPolicy` on
    /// `users:user/<id>`. Always true.
    async fn detach_user_policy(
        &self,
        ctx: &Context<'_>,
        user_id: Uuid,
        policy: String,
    ) -> Result<bool> {
        self.use_cases
            .detach_user_policy
            .execute(graphql_actor(ctx), user_id, &policy)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Creates a group, or changes an existing one's description. Needs
    /// `access:PutGroup` on `access:group/<name>`.
    async fn put_group(
        &self,
        ctx: &Context<'_>,
        name: String,
        input: PutGroupRequest,
    ) -> Result<GroupDto> {
        let group = self
            .use_cases
            .put_group
            .execute(graphql_actor(ctx), &name, &input.description)
            .await
            .map_err(graphql_error)?;
        Ok(group.into())
    }

    /// Deletes a group; its members lose what it gave them. Needs
    /// `access:DeleteGroup`. Always true.
    async fn delete_group(&self, ctx: &Context<'_>, name: String) -> Result<bool> {
        self.use_cases
            .delete_group
            .execute(graphql_actor(ctx), &name)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Adds a user to a group. Needs `access:AddGroupMember` on
    /// `access:group/<group>`. Always true.
    async fn add_group_member(
        &self,
        ctx: &Context<'_>,
        group: String,
        user_id: Uuid,
    ) -> Result<bool> {
        self.use_cases
            .add_group_member
            .execute(graphql_actor(ctx), &group, user_id)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Takes a user out of a group. Needs `access:RemoveGroupMember` on
    /// `access:group/<group>`. Always true.
    async fn remove_group_member(
        &self,
        ctx: &Context<'_>,
        group: String,
        user_id: Uuid,
    ) -> Result<bool> {
        self.use_cases
            .remove_group_member
            .execute(graphql_actor(ctx), &group, user_id)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Gives a group a role. Needs `access:AssignGroupRole` on
    /// `access:role/<role>`. Always true.
    async fn assign_group_role(
        &self,
        ctx: &Context<'_>,
        group: String,
        role: String,
    ) -> Result<bool> {
        self.use_cases
            .assign_group_role
            .execute(graphql_actor(ctx), &group, &role)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Takes a role away from a group. Needs `access:RevokeGroupRole` on
    /// `access:role/<role>`. Always true.
    async fn revoke_group_role(
        &self,
        ctx: &Context<'_>,
        group: String,
        role: String,
    ) -> Result<bool> {
        self.use_cases
            .revoke_group_role
            .execute(graphql_actor(ctx), &group, &role)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Attaches a policy to a group. Needs `access:AttachGroupPolicy` on
    /// `access:group/<group>`. Always true.
    async fn attach_group_policy(
        &self,
        ctx: &Context<'_>,
        group: String,
        policy: String,
    ) -> Result<bool> {
        self.use_cases
            .attach_group_policy
            .execute(graphql_actor(ctx), &group, &policy)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Detaches a policy from a group. Needs `access:DetachGroupPolicy` on
    /// `access:group/<group>`. Always true.
    async fn detach_group_policy(
        &self,
        ctx: &Context<'_>,
        group: String,
        policy: String,
    ) -> Result<bool> {
        self.use_cases
            .detach_group_policy
            .execute(graphql_actor(ctx), &group, &policy)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }
}
