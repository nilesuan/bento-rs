use std::sync::Arc;

use async_trait::async_trait;
use features_domain::ChangeLog;
use kernel::{AppError, Change, ChangeFilter, ChangeRecords, Page, PageRequest};

/// The records of the rollouts that were set, as the audit module reads
/// them for its one list (ADR 0047). It asks the authorizer nothing: the
/// audit module authorized its caller.
pub(crate) struct Records(pub(crate) Arc<dyn ChangeLog>);

#[async_trait]
impl ChangeRecords for Records {
    async fn list_changes(
        &self,
        filter: &ChangeFilter,
        page: &PageRequest,
    ) -> Result<Page<Change>, AppError> {
        self.0.list(filter, page.clone()).await
    }
}

#[cfg(test)]
mod tests {
    use features_domain::FeatureCatalog;
    use features_infrastructure::InMemoryFeatureStore;
    use kernel::{Actor, Author, testing::FakeAuthorizer};
    use uuid::Uuid;

    use super::*;
    use crate::{
        FeaturesUseCases, UpdateFeatureInput,
        testing::{REORDER, THUMBNAILS, clock},
    };

    #[tokio::test]
    async fn the_audit_module_reads_the_rollouts_that_were_set() {
        let store = Arc::new(InMemoryFeatureStore::default());
        let use_cases = FeaturesUseCases::new(
            Arc::new(FakeAuthorizer::allow_all()),
            store.clone(),
            store,
            FeatureCatalog::new([REORDER, THUMBNAILS]).unwrap(),
            Arc::new(clock()),
        );
        let admin = Uuid::now_v7();
        use_cases
            .update_feature
            .execute(
                &Actor::user(admin),
                REORDER.name(),
                UpdateFeatureInput::default(),
            )
            .await
            .unwrap();

        let listed = use_cases
            .change_records()
            .list_changes(&ChangeFilter::default(), &PageRequest::first(10).unwrap())
            .await
            .unwrap();

        let [record] = listed.into_items().try_into().expect("one record");
        assert_eq!(record.by, Author::User(admin));
        assert_eq!(record.action, "features:UpdateFeature");
    }
}
