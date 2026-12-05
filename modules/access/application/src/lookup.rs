use access_domain::{
    AccessError, Group, GroupName, GroupRepository, Policy, PolicyName, PolicyRepository, Role,
    RoleName, RoleRepository,
};
use kernel::AppError;

/// The role, or `access.unknown_role`.
pub(crate) async fn existing_role(
    roles: &dyn RoleRepository,
    name: &RoleName,
) -> Result<Role, AppError> {
    roles
        .find(name)
        .await?
        .ok_or_else(|| AccessError::UnknownRole.into())
}

/// The policy, or `access.unknown_policy`.
pub(crate) async fn existing_policy(
    policies: &dyn PolicyRepository,
    name: &PolicyName,
) -> Result<Policy, AppError> {
    policies
        .find(name)
        .await?
        .ok_or_else(|| AccessError::UnknownPolicy.into())
}

/// The group, or `access.unknown_group`.
pub(crate) async fn existing_group(
    groups: &dyn GroupRepository,
    name: &GroupName,
) -> Result<Group, AppError> {
    groups
        .find(name)
        .await?
        .ok_or_else(|| AccessError::UnknownGroup.into())
}
