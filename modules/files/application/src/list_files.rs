use std::sync::Arc;

use files_domain::{
    FileRepository, OwnerId,
    authorization::{ALL_FILES, LIST_FILES, OWNER_ID},
};
use kernel::{Actor, AppError, Authorizer, Page, PageRequest};
use uuid::Uuid;

use crate::FileView;

/// Lists an owner's files, a page at a time, newest first: the signed-in user's own when no
/// owner is given. Needs `files:ListFiles` on `urn:bento::files:file/*`, with the
/// owner as `files:OwnerId`.
#[derive(Clone)]
pub struct ListFiles {
    authorizer: Arc<dyn Authorizer>,
    files: Arc<dyn FileRepository>,
}

impl ListFiles {
    pub fn new(authorizer: Arc<dyn Authorizer>, files: Arc<dyn FileRepository>) -> Self {
        Self { authorizer, files }
    }

    pub async fn execute(
        &self,
        actor: &Actor,
        owner_id: Option<Uuid>,
        page: PageRequest,
    ) -> Result<Page<FileView>, AppError> {
        let owner_id = owner_id.or(actor.user_id());
        let mut request = LIST_FILES.on(ALL_FILES);
        if let Some(id) = owner_id {
            request = request.with(OWNER_ID, id);
        }
        self.authorizer.authorize(actor, &request).await?;
        let owner_id = match owner_id {
            Some(id) => id,
            None => actor.require_user()?,
        };
        let files = self
            .files
            .list_by_owner(OwnerId::from_uuid(owner_id), page)
            .await?;
        Ok(files.map(|file| FileView::from(&file)))
    }
}

#[cfg(test)]
mod tests {
    use files_infrastructure::{InMemoryBlobStore, InMemoryFileRepository};
    use kernel::testing::FakeAuthorizer;

    use super::*;
    use crate::testing::{stored_file, user};

    #[tokio::test]
    async fn lists_the_callers_own_files_by_default() {
        let files = Arc::new(InMemoryFileRepository::default());
        let blobs = InMemoryBlobStore::default();
        let ada = Uuid::now_v7();
        stored_file(&files, &blobs, ada).await;
        stored_file(&files, &blobs, Uuid::now_v7()).await;
        let authorizer = Arc::new(FakeAuthorizer::allow_all());

        let listed = ListFiles::new(authorizer.clone(), files)
            .execute(&user(ada), None, PageRequest::default())
            .await
            .unwrap();

        assert_eq!(listed.items().len(), 1);
        assert_eq!(listed.items()[0].owner_id, ada);
        assert_eq!(
            authorizer.asked(),
            [LIST_FILES.on(ALL_FILES).with(OWNER_ID, ada)]
        );
    }

    #[tokio::test]
    async fn another_owners_files_need_a_policy() {
        let files = Arc::new(InMemoryFileRepository::default());
        let bob = Uuid::now_v7();
        stored_file(&files, &InMemoryBlobStore::default(), bob).await;
        let list = ListFiles::new(
            Arc::new(FakeAuthorizer::allowing(move |actor, _| {
                actor.user_id() == Some(bob)
            })),
            files,
        );

        let err = list
            .execute(&user(Uuid::now_v7()), Some(bob), PageRequest::default())
            .await
            .unwrap_err();
        let anonymous = list
            .execute(&Actor::anonymous(), None, PageRequest::default())
            .await
            .unwrap_err();

        assert_eq!(err.code(), "authorization.denied");
        assert_eq!(anonymous.code(), "authentication.required");
    }
}
