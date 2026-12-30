use std::sync::Arc;

use async_trait::async_trait;
use identity_contracts::ServiceAccountDirectory;
use identity_domain::ServiceAccountRepository;
use kernel::AppError;
use uuid::Uuid;

/// The identity module's [`ServiceAccountDirectory`] contract, over its
/// store.
pub struct ServiceAccountDirectoryService {
    accounts: Arc<dyn ServiceAccountRepository>,
}

impl ServiceAccountDirectoryService {
    pub fn new(accounts: Arc<dyn ServiceAccountRepository>) -> Self {
        Self { accounts }
    }
}

#[async_trait]
impl ServiceAccountDirectory for ServiceAccountDirectoryService {
    async fn service_account_exists(&self, id: Uuid) -> Result<bool, AppError> {
        Ok(self.accounts.find(id).await?.is_some())
    }

    async fn service_accounts_among(&self, ids: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
        self.accounts.among(ids).await
    }

    async fn service_accounts_ever_among(&self, ids: &[Uuid]) -> Result<Vec<Uuid>, AppError> {
        self.accounts.ever_among(ids).await
    }
}

#[cfg(test)]
mod tests {
    use identity_contracts::ServiceAccountDirectory;
    use uuid::Uuid;

    use super::*;
    use crate::testing::Harness;

    #[tokio::test]
    async fn knows_the_service_accounts_that_exist() {
        let harness = Harness::new();
        let id = harness.service_account("etl").await;
        let directory = ServiceAccountDirectoryService::new(Arc::new(harness.store.clone()));

        assert!(directory.service_account_exists(id).await.unwrap());
        assert!(
            !directory
                .service_account_exists(Uuid::now_v7())
                .await
                .unwrap()
        );
        assert_eq!(
            directory
                .service_accounts_among(&[Uuid::now_v7(), id])
                .await
                .unwrap(),
            [id]
        );
    }

    #[tokio::test]
    async fn remembers_the_service_accounts_that_are_gone() {
        let harness = Harness::new();
        let id = harness.service_account("etl").await;
        harness
            .service_accounts
            .delete_service_account
            .execute(&harness.admin(), id)
            .await
            .unwrap();
        let directory = ServiceAccountDirectoryService::new(Arc::new(harness.store.clone()));
        let asked = [Uuid::now_v7(), id];

        let there = directory.service_accounts_among(&asked).await.unwrap();
        let ever = directory.service_accounts_ever_among(&asked).await.unwrap();

        assert_eq!((there, ever), (Vec::new(), vec![id]));
    }
}
