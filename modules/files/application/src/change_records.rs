use std::sync::Arc;

use async_trait::async_trait;
use files_domain::ChangeLog;
use kernel::{AppError, Change, ChangeFilter, ChangeRecords, Page, PageRequest};

/// The records of the files that someone deleted from another user, as the
/// audit module reads them for its one list (ADR 0047). It asks the
/// authorizer nothing: the audit module authorized its caller.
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
    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use kernel::{
        Actor, Author, SystemClock, TimeDelta,
        testing::{FakeAuthorizer, FakeFeatures, FakeJobs},
    };
    use uuid::Uuid;

    use super::*;
    use crate::{FilesUseCases, testing::stored_file};

    #[tokio::test]
    async fn the_audit_module_reads_the_files_deleted_from_other_users() {
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = Arc::new(InMemoryBlobStore::default());
        let use_cases = FilesUseCases::new(
            Arc::new(FakeAuthorizer::allow_all()),
            files.clone(),
            files.clone(),
            blobs.clone(),
            Arc::new(FakeJobs::new()),
            Arc::new(FakeFeatures::off()),
            Arc::new(SystemClock),
            TimeDelta::days(1),
        );
        let ada = Uuid::now_v7();
        let theirs = stored_file(&files, &blobs, ada).await;
        let own = stored_file(&files, &blobs, ada).await;
        let admin = Uuid::now_v7();
        use_cases
            .delete_file
            .execute(&Actor::user(admin), theirs.id().as_uuid())
            .await
            .unwrap();
        use_cases
            .delete_file
            .execute(&Actor::user(ada), own.id().as_uuid())
            .await
            .unwrap();

        let records = use_cases.change_records();
        let listed = records
            .list_changes(&ChangeFilter::default(), &PageRequest::first(10).unwrap())
            .await
            .unwrap();

        let [record] = listed.into_items().try_into().expect("one record");
        assert_eq!(record.by, Author::User(admin));
        assert_eq!(record.action, "files:DeleteFile");
        assert_eq!(record.principal, Some(ada));
        assert!(
            records.own_list().is_none(),
            "the module has no list of its own"
        );
    }
}
