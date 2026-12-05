use access_domain::{
    AccessError, Group, GroupName, GroupRepository, KnownPrincipals, Policy, PolicyName,
    PolicyRepository, Principal, Role, RoleName, RoleRepository,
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

/// Nothing, if `principal` is a principal of its kind; otherwise its
/// `access.unknown_user` or `access.unknown_service_account`. A user's and a
/// service account's grants are kept by id alone, so a use case that was
/// allowed on one kind's resource checks the kind before it touches them.
pub(crate) async fn known_principal(
    principals: &dyn KnownPrincipals,
    principal: Principal,
) -> Result<(), AppError> {
    if principals.find(principal.id()).await? == Some(principal) {
        Ok(())
    } else {
        Err(principal.unknown().into())
    }
}
