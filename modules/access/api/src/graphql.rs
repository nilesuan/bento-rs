use access_application::{AccessUseCases, Principal};
use async_graphql::{Context, Object, Result, connection::Connection};
use kernel::{ChangeFilter, ErrorKind};
use uuid::Uuid;
use web::{ChangeDto, connection, graphql_actor, graphql_error, graphql_page};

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
    /// Every policy, by name, with its document. Needs
    /// `access:ListPolicies`, then `access:ListPolicies` and
    /// `access:GetPolicy` for each policy, as reading the policy does: a
    /// caller who may not read policies is refused the list, with
    /// `FORBIDDEN`.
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
    /// Needs `access:GetPolicy` on `urn:bento::access:policy/<name>`.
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
    /// else's needs `access:ListUserRoles` on `urn:bento::users:user/<id>`.
    async fn user_roles(&self, ctx: &Context<'_>, user_id: Uuid) -> Result<Vec<RoleDto>> {
        self.roles_of(ctx, Principal::User(user_id)).await
    }

    /// The groups a user is a member of. Everyone may list their own;
    /// anyone else's needs `access:ListUserGroups` on `urn:bento::users:user/<id>`.
    async fn user_groups(&self, ctx: &Context<'_>, user_id: Uuid) -> Result<Vec<GroupDto>> {
        self.groups_of(ctx, Principal::User(user_id)).await
    }

    /// The policies attached to a user directly, not through a role or a
    /// group. Everyone may list their own; anyone else's needs
    /// `access:ListUserPolicies` on `urn:bento::users:user/<id>`.
    async fn user_policies(&self, ctx: &Context<'_>, user_id: Uuid) -> Result<Vec<PolicyDto>> {
        self.policies_of(ctx, Principal::User(user_id)).await
    }

    /// The roles a service account was given, without `service`, which
    /// every service account holds. Needs `access:ListUserRoles` on
    /// `urn:bento::identity:service-account/<id>`.
    async fn service_account_roles(
        &self,
        ctx: &Context<'_>,
        service_account_id: Uuid,
    ) -> Result<Vec<RoleDto>> {
        self.roles_of(ctx, Principal::ServiceAccount(service_account_id))
            .await
    }

    /// The groups a service account is a member of. Needs
    /// `access:ListUserGroups` on `urn:bento::identity:service-account/<id>`.
    async fn service_account_groups(
        &self,
        ctx: &Context<'_>,
        service_account_id: Uuid,
    ) -> Result<Vec<GroupDto>> {
        self.groups_of(ctx, Principal::ServiceAccount(service_account_id))
            .await
    }

    /// The policies attached to a service account directly. Needs
    /// `access:ListUserPolicies` on `urn:bento::identity:service-account/<id>`.
    async fn service_account_policies(
        &self,
        ctx: &Context<'_>,
        service_account_id: Uuid,
    ) -> Result<Vec<PolicyDto>> {
        self.policies_of(ctx, Principal::ServiceAccount(service_account_id))
            .await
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
    /// names. Needs `access:ListGroupMembers` on `urn:bento::access:group/<group>`.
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

    /// Who changed policies, roles and groups, and what users and service
    /// accounts hold, and when: the newest first, a page at a time, made by
    /// `actor`, given to or taken from `principal`, or on or linking
    /// `resource`, when given. Needs `access:ListChanges`.
    #[allow(clippy::too_many_arguments)] // A filter of three, and a page of four, as GraphQL takes them.
    async fn access_changes(
        &self,
        ctx: &Context<'_>,
        actor: Option<Uuid>,
        principal: Option<Uuid>,
        resource: Option<String>,
        first: Option<i32>,
        after: Option<String>,
        last: Option<i32>,
        before: Option<String>,
    ) -> Result<Connection<String, ChangeDto>> {
        let page = graphql_page(first, after, last, before)?;
        let filter = ChangeFilter {
            actor,
            principal,
            resource,
        };
        let changes = self
            .use_cases
            .list_changes
            .execute(graphql_actor(ctx), &filter, page)
            .await
            .map_err(graphql_error)?;
        Ok(connection(changes))
    }
}

impl AccessQuery {
    async fn roles_of(&self, ctx: &Context<'_>, principal: Principal) -> Result<Vec<RoleDto>> {
        let roles = self
            .use_cases
            .list_user_roles
            .execute(graphql_actor(ctx), principal)
            .await
            .map_err(graphql_error)?;
        Ok(roles.into_iter().map(RoleDto::from).collect())
    }

    async fn groups_of(&self, ctx: &Context<'_>, principal: Principal) -> Result<Vec<GroupDto>> {
        let groups = self
            .use_cases
            .list_user_groups
            .execute(graphql_actor(ctx), principal)
            .await
            .map_err(graphql_error)?;
        Ok(groups.into_iter().map(GroupDto::from).collect())
    }

    async fn policies_of(&self, ctx: &Context<'_>, principal: Principal) -> Result<Vec<PolicyDto>> {
        let policies = self
            .use_cases
            .list_user_policies
            .execute(graphql_actor(ctx), principal)
            .await
            .map_err(graphql_error)?;
        Ok(policies.into_iter().map(PolicyDto::from).collect())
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
    /// document. Needs `access:PutPolicy` on `urn:bento::access:policy/<name>`.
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
    /// `access:PutRole` on `urn:bento::access:role/<name>`.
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
    /// `urn:bento::access:role/<role>`. Always true.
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
    /// `urn:bento::access:role/<role>`. Always true.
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
    /// `urn:bento::access:role/<role>`. Always true.
    async fn assign_role(&self, ctx: &Context<'_>, user_id: Uuid, role: String) -> Result<bool> {
        self.assign(ctx, Principal::User(user_id), &role).await
    }

    /// Takes a role away from a user. Needs `access:RevokeRole` on
    /// `urn:bento::access:role/<role>`. Always true.
    async fn revoke_role(&self, ctx: &Context<'_>, user_id: Uuid, role: String) -> Result<bool> {
        self.revoke(ctx, Principal::User(user_id), &role).await
    }

    /// Attaches a policy to a user. Needs `access:AttachUserPolicy` on
    /// `urn:bento::users:user/<id>`. Always true.
    async fn attach_user_policy(
        &self,
        ctx: &Context<'_>,
        user_id: Uuid,
        policy: String,
    ) -> Result<bool> {
        self.attach(ctx, Principal::User(user_id), &policy).await
    }

    /// Detaches a policy from a user. Needs `access:DetachUserPolicy` on
    /// `urn:bento::users:user/<id>`. Always true.
    async fn detach_user_policy(
        &self,
        ctx: &Context<'_>,
        user_id: Uuid,
        policy: String,
    ) -> Result<bool> {
        self.detach(ctx, Principal::User(user_id), &policy).await
    }

    /// Gives a service account a role. Needs `access:AssignRole` on
    /// `urn:bento::access:role/<role>`. Always true.
    async fn assign_service_account_role(
        &self,
        ctx: &Context<'_>,
        service_account_id: Uuid,
        role: String,
    ) -> Result<bool> {
        self.assign(ctx, Principal::ServiceAccount(service_account_id), &role)
            .await
    }

    /// Takes a role away from a service account. Needs `access:RevokeRole`
    /// on `urn:bento::access:role/<role>`. Always true.
    async fn revoke_service_account_role(
        &self,
        ctx: &Context<'_>,
        service_account_id: Uuid,
        role: String,
    ) -> Result<bool> {
        self.revoke(ctx, Principal::ServiceAccount(service_account_id), &role)
            .await
    }

    /// Attaches a policy to a service account. Needs
    /// `access:AttachUserPolicy` on `urn:bento::identity:service-account/<id>`. Always
    /// true.
    async fn attach_service_account_policy(
        &self,
        ctx: &Context<'_>,
        service_account_id: Uuid,
        policy: String,
    ) -> Result<bool> {
        self.attach(ctx, Principal::ServiceAccount(service_account_id), &policy)
            .await
    }

    /// Detaches a policy from a service account. Needs
    /// `access:DetachUserPolicy` on `urn:bento::identity:service-account/<id>`. Always
    /// true.
    async fn detach_service_account_policy(
        &self,
        ctx: &Context<'_>,
        service_account_id: Uuid,
        policy: String,
    ) -> Result<bool> {
        self.detach(ctx, Principal::ServiceAccount(service_account_id), &policy)
            .await
    }

    /// Creates a group, or changes an existing one's description. Needs
    /// `access:PutGroup` on `urn:bento::access:group/<name>`.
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

    /// Adds a user or a service account, by its id, to a group. Needs
    /// `access:AddGroupMember` on `urn:bento::access:group/<group>`. Always true.
    async fn add_group_member(
        &self,
        ctx: &Context<'_>,
        group: String,
        member_id: Uuid,
    ) -> Result<bool> {
        self.use_cases
            .add_group_member
            .execute(graphql_actor(ctx), &group, member_id)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Takes a user or a service account out of a group. Needs
    /// `access:RemoveGroupMember` on `urn:bento::access:group/<group>`. Always true.
    async fn remove_group_member(
        &self,
        ctx: &Context<'_>,
        group: String,
        member_id: Uuid,
    ) -> Result<bool> {
        self.use_cases
            .remove_group_member
            .execute(graphql_actor(ctx), &group, member_id)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    /// Gives a group a role. Needs `access:AssignGroupRole` on
    /// `urn:bento::access:role/<role>`. Always true.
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
    /// `urn:bento::access:role/<role>`. Always true.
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
    /// `urn:bento::access:group/<group>`. Always true.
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
    /// `urn:bento::access:group/<group>`. Always true.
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

impl AccessMutation {
    async fn assign(&self, ctx: &Context<'_>, principal: Principal, role: &str) -> Result<bool> {
        self.use_cases
            .assign_role
            .execute(graphql_actor(ctx), principal, role)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    async fn revoke(&self, ctx: &Context<'_>, principal: Principal, role: &str) -> Result<bool> {
        self.use_cases
            .revoke_role
            .execute(graphql_actor(ctx), principal, role)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    async fn attach(&self, ctx: &Context<'_>, principal: Principal, policy: &str) -> Result<bool> {
        self.use_cases
            .attach_user_policy
            .execute(graphql_actor(ctx), principal, policy)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }

    async fn detach(&self, ctx: &Context<'_>, principal: Principal, policy: &str) -> Result<bool> {
        self.use_cases
            .detach_user_policy
            .execute(graphql_actor(ctx), principal, policy)
            .await
            .map_err(graphql_error)?;
        Ok(true)
    }
}
