use std::sync::Arc;

use identity_domain::{
    IdentityError, ServiceAccountRepository,
    authorization::{self, GET_SERVICE_ACCOUNT},
};
use kernel::{Actor, AppError, Authorizer};
use uuid::Uuid;

use crate::{IdentityPorts, ServiceAccountView};

/// One service account. Needs `identity:GetServiceAccount` on
/// `urn:bento::identity:service-account/<id>`: the built-in `IdentitySelfService`
/// policy lets every service account read its own.
#[derive(Clone)]
pub struct GetServiceAccount {
    authorizer: Arc<dyn Authorizer>,
    accounts: Arc<dyn ServiceAccountRepository>,
}

impl GetServiceAccount {
    pub fn new(ports: &IdentityPorts) -> Self {
        Self {
            authorizer: ports.authorizer.clone(),
            accounts: ports.service_accounts.clone(),
        }
    }

    pub async fn execute(&self, actor: &Actor, id: Uuid) -> Result<ServiceAccountView, AppError> {
        self.authorizer
            .authorize(
                actor,
                &GET_SERVICE_ACCOUNT.on(authorization::service_account(id)),
            )
            .await?;
        let account = self
            .accounts
            .find(id)
            .await?
            .ok_or(IdentityError::UnknownServiceAccount)?;
        Ok(account.into())
    }
}

#[cfg(test)]
mod tests {
    use uuid::Uuid;

    use crate::testing::Harness;

    #[tokio::test]
    async fn reads_one_by_id() {
        let harness = Harness::new();
        let admin = harness.admin();
        let id = harness.service_account("etl").await;
        let get = |id| {
            harness
                .service_accounts
                .get_service_account
                .execute(&admin, id)
        };

        assert_eq!(get(id).await.unwrap().name, "etl");
        assert_eq!(
            harness.authorizer.asked().last().unwrap().resource(),
            format!("urn:bento::identity:service-account/{id}")
        );
        assert_eq!(
            get(Uuid::now_v7()).await.unwrap_err().code(),
            "identity.unknown_service_account"
        );
    }
}
