use std::sync::Arc;

use access_contracts::PermissionDirectory;
use async_trait::async_trait;
use identity_domain::GrantedPermissions;
use kernel::AppError;
use uuid::Uuid;

/// Answers the identity domain's [`GrantedPermissions`] port with the
/// access module's public contract.
#[derive(Clone)]
pub struct AccessGrantedPermissions {
    directory: Arc<dyn PermissionDirectory>,
}

impl AccessGrantedPermissions {
    pub fn new(directory: Arc<dyn PermissionDirectory>) -> Self {
        Self { directory }
    }
}

#[async_trait]
impl GrantedPermissions for AccessGrantedPermissions {
    async fn grants_of(&self, user_id: Uuid) -> Result<Vec<String>, AppError> {
        self.directory.permissions_of(user_id).await
    }
}
