use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// One of the organizations that a deployment serves, such as Acme, whose
/// people, roles and data are kept apart from every other's
/// ([ADR 0220](../../../docs/adr/0220-keep-each-tenants-rows-apart.md)).
///
/// What is no tenant's is the deployment's own, so whose a thing is, is an
/// `Option<TenantId>`: `None` for the deployment. A deployment that serves one
/// organization has no tenants, and everything in it is its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "Uuid", into = "Uuid")]
pub struct TenantId(Uuid);

impl TenantId {
    /// A new, time-ordered (UUIDv7) id.
    pub fn generate() -> Self {
        Self(Uuid::now_v7())
    }

    /// The tenant that a column `tenant_id` names, or `None` for all zeros,
    /// which stand for the deployment itself, so that no row and no index has
    /// a null there.
    pub const fn from_uuid(id: Uuid) -> Option<Self> {
        if id.is_nil() { None } else { Some(Self(id)) }
    }

    pub const fn as_uuid(self) -> Uuid {
        self.0
    }
}

impl fmt::Display for TenantId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// Something named the deployment, by all zeros, where only a tenant will do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotATenant;

impl fmt::Display for NotATenant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("all zeros are no tenant's id: they stand for the deployment itself")
    }
}

impl std::error::Error for NotATenant {}

impl TryFrom<Uuid> for TenantId {
    type Error = NotATenant;

    fn try_from(id: Uuid) -> Result<Self, NotATenant> {
        Self::from_uuid(id).ok_or(NotATenant)
    }
}

impl From<TenantId> for Uuid {
    fn from(tenant: TenantId) -> Self {
        tenant.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_zeros_are_the_deployment_and_no_tenant() {
        let id = Uuid::now_v7();

        assert_eq!(TenantId::from_uuid(Uuid::nil()), None);
        assert_eq!(TenantId::from_uuid(id).map(TenantId::as_uuid), Some(id));
        assert_eq!(TenantId::try_from(Uuid::nil()), Err(NotATenant));
        assert_eq!(TenantId::generate().as_uuid().get_version_num(), 7);
    }

    #[test]
    fn reads_and_writes_as_its_uuid_alone() {
        let tenant = TenantId::from_uuid(Uuid::from_u128(7)).unwrap();
        let written = r#""00000000-0000-0000-0000-000000000007""#;

        assert_eq!(serde_json::to_string(&tenant).unwrap(), written);
        assert_eq!(serde_json::from_str::<TenantId>(written).unwrap(), tenant);
        assert_eq!(format!("\"{tenant}\""), written);
        let nobody = r#""00000000-0000-0000-0000-000000000000""#;
        let refused = serde_json::from_str::<TenantId>(nobody).unwrap_err();
        assert!(refused.to_string().contains("no tenant's id"), "{refused}");
    }
}
